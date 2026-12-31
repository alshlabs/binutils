//! `pi-subagent-mcp` is an MCP server over stdio that exposes tools for delegating
//! work to `pi`: `run`, `list_models` and `list_sessions`.
//!
//! All tools talk to `pi --mode rpc`, using the `pi` installed next to this binary (`pi`, or
//! `pi/bin/pi` from its release archive), not whichever `pi` is on `PATH`.
//!
//! `self-update [--check]` updates this binary itself.
//!
//! `run` creates or resumes a session under `<PI_RUN_DIR>/sessions/<id>/`, starts
//! `pi --mode rpc --session-dir <folder> --session-id <id> --model <model>` in the session's
//! folder, sends it the prompt, streams progress as MCP progress notifications, closes pi's
//! stdin once it has settled, and returns pi's final assistant text followed by the session ID.
//! Dialogs of pi's extensions are cancelled, as nobody can answer them. A session's `meta.json`
//! records its absolute `cwd`, `model`, `read_only` setting and a short label from its first
//! prompt. `read_only` restricts pi to `read,grep,find,ls` and disables MCP on every run.
//! `thinking` adds `--thinking <level>`; without it, a resumed session keeps the level it last
//! used. Sessions are locked while a run is active. A new session whose first run saves no
//! conversation is removed; other sessions are never deleted automatically.
//!
//! `list_sessions` returns the 20 most recently used and resumable sessions, newest first,
//! with the seconds since each was last used.
//! `list_models` asks `pi --mode rpc` for its models and prints them with the thinking levels
//! each supports and the default model; `pi --list-models` only says whether a model thinks.
//!
//! `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`). `PI_RUN_DIR`
//! sets where logs and sessions are stored (default `~/.cache/pi-run`), with times in UTC.
//!
//! When the client cancels a call or closes stdin, pi is asked to stop, then killed if it
//! is still running after a grace period.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::fs::TryLockError;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::ChildStdin;
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::mpsc;
use std::sync::mpsc::Receiver;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::mpsc::Sender;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use clap::Parser;
use platform_rpc as rpc;
use platform_self_update::SelfUpdateCommand;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

const DEFAULT_MODEL: &str = "prospecta/deepseek-flash";
const SERVER_NAME: &str = "pi";
const SERVER_VERSION: &str = "1.0.0";
const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 5] = [
  LATEST_PROTOCOL_VERSION,
  "2025-06-18",
  "2025-03-26",
  "2024-11-05",
  "2024-10-07",
];
const PROMPT_ID: &str = "prompt";
const HEARTBEAT: Duration = Duration::from_secs(10);
const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const STOP_GRACE: Duration = Duration::from_secs(3);
const STDERR_MAX_BYTES: usize = 32_768;
const STDERR_MAX_CHARS: usize = 4_000;
const SHORT_MAX_CHARS: usize = 200;
const SESSIONS_LIST_LIMIT: usize = 20;
const META_FILE: &str = "meta.json";
const LOCK_FILE: &str = "lock";
const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

const RUN_DESCRIPTION: &str = "Delegate a task to the pi coding agent and return its final answer. pi cannot see this conversation: a new session needs a self-contained prompt with file paths, constraints and the expected output. Pass session_id to follow up in the same session with its context kept. Use one session per task. Parallel sessions share the filesystem, so give parallel writers separate git worktrees through cwd.";
const LIST_MODELS_DESCRIPTION: &str = "List the models pi can use, with the thinking levels each supports. Pass the first column to run's model parameter and one of the levels to its thinking parameter.";
const LIST_SESSIONS_DESCRIPTION: &str = "List the 20 most recently used pi subagent sessions, newest first, with their ID, label, cwd, model, read_only setting and last_used_secs_ago. Pass a session's ID to run as session_id to continue it.";

#[derive(Debug, clap::Parser)]
pub struct PiSubagentMcpCommand {
  #[command(subcommand)]
  command: Option<PiSubagentMcpSubcommand>,
}

#[derive(Debug, clap::Subcommand)]
enum PiSubagentMcpSubcommand {
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  if let Some(PiSubagentMcpSubcommand::SelfUpdate(args)) = PiSubagentMcpCommand::parse().command {
    return platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args);
  }
  let model = match std::env::var_os("PI_MODEL") {
    Some(model) => model.to_string_lossy().into_owned(),
    None => DEFAULT_MODEL.to_owned(),
  };
  let log_dir = match std::env::var_os("PI_RUN_DIR").filter(|dir| !dir.is_empty()) {
    Some(dir) => PathBuf::from(dir),
    None => std::env::home_dir()
      .context("find the home folder")?
      .join(".cache")
      .join("pi-run"),
  };
  let log_dir = absolute_run_dir(&log_dir)?;
  let sessions_dir = log_dir.join("sessions");
  let mut server = Server {
    model,
    log_dir,
    sessions_dir,
    pi: sibling_pi()?,
  };
  run_server(&mut server, io::stdin(), &mut io::stdout().lock())
}

fn sibling_pi() -> anyhow::Result<PathBuf> {
  let exe = std::env::current_exe().context("find this executable")?;
  let exe = dunce::canonicalize(&exe).with_context(|| format!("resolve {}", exe.display()))?;
  let dir = exe
    .parent()
    .with_context(|| format!("no folder for {}", exe.display()))?;
  find_pi(dir)
}

fn find_pi(dir: &Path) -> anyhow::Result<PathBuf> {
  let name = format!("pi{}", std::env::consts::EXE_SUFFIX);
  let installed = dir.join("pi").join("bin").join(&name);
  for pi in [dir.join(&name), installed.clone()] {
    if pi.is_file() {
      return Ok(pi);
    }
  }
  anyhow::bail!(
    "{} is missing, install pi next to pi-subagent-mcp",
    installed.display()
  )
}

fn absolute_run_dir(log_dir: &Path) -> anyhow::Result<PathBuf> {
  std::path::absolute(log_dir).with_context(|| format!("resolve PI_RUN_DIR {}", log_dir.display()))
}

struct Pending {
  id: Value,
  progress_token: Option<Value>,
  progress: u64,
  started: Instant,
  cancel: Sender<WorkerInput>,
}

enum MainEvent {
  Message(Value),
  Eof,
  ReadError(String),
  Progress { key: String, message: String },
  Done { key: String, result: Value },
}

enum WorkerInput {
  Event(Value),
  StdoutEof,
  Cancel,
}

#[derive(Default)]
struct RunInput {
  prompt: String,
  cwd: Option<String>,
  read_only: Option<bool>,
  model: Option<String>,
  thinking: Option<String>,
  session_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionMeta {
  cwd: String,
  model: String,
  read_only: bool,
  label: String,
}

struct SessionSetup {
  id: String,
  dir: PathBuf,
  meta: SessionMeta,
  lock: File,
  created: bool,
}

struct RunExecution {
  result: Result<String, RunFailure>,
  session_id: Option<String>,
  session_dir: Option<PathBuf>,
}

struct RunRequest {
  input: RunInput,
  log: PathBuf,
  pi: PathBuf,
  sessions_dir: PathBuf,
  default_model: String,
  progress_enabled: bool,
}

enum ToolCall {
  Run(RunInput),
  ListModels,
}

enum RunFailure {
  Aborted,
  Message(String),
}

enum LoopEnd {
  Canceled,
  Exited(ExitStatus),
  Failed(String),
}

struct Server {
  model: String,
  log_dir: PathBuf,
  sessions_dir: PathBuf,
  pi: PathBuf,
}

fn run_server(
  server: &mut Server,
  input: impl Read + Send + 'static,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let (events_tx, events_rx) = mpsc::channel::<MainEvent>();
  let reader_tx = events_tx.clone();
  let reader = thread::spawn(move || read_client(input, &reader_tx));
  let mut pending: HashMap<String, Pending> = HashMap::new();
  let mut workers: Vec<JoinHandle<()>> = Vec::new();
  let mut stdin_open = true;
  let mut read_error: Option<String> = None;
  let mut result = Ok(());
  while stdin_open {
    let event = match events_rx.recv() {
      Ok(event) => event,
      Err(error) => {
        result = Err(error).context("receive server events");
        break;
      }
    };
    let step = match event {
      MainEvent::Message(message) => {
        server.handle_message(&message, out, &mut pending, &mut workers, &events_tx)
      }
      MainEvent::Eof => {
        stdin_open = false;
        cancel_all(&mut pending);
        Ok(())
      }
      MainEvent::ReadError(error) => {
        stdin_open = false;
        read_error = Some(error);
        cancel_all(&mut pending);
        Ok(())
      }
      MainEvent::Progress { key, message } => send_progress(&key, &message, &mut pending, out),
      MainEvent::Done { key, result } => {
        if let Some(request) = pending.remove(&key) {
          rpc::write(out, &rpc::response(&request.id, &result)).context("send the tool result")
        } else {
          Ok(())
        }
      }
    };
    if let Err(error) = step {
      cancel_all(&mut pending);
      result = Err(error);
      break;
    }
  }
  if !stdin_open {
    match reader.join() {
      Ok(()) => {}
      Err(_) => {
        if result.is_ok() {
          result = Err(anyhow::anyhow!("client reader thread failed"));
        }
      }
    }
  }
  let mut worker_failure = None;
  for worker in workers {
    if worker.join().is_err() && worker_failure.is_none() {
      worker_failure = Some(anyhow::anyhow!("worker thread failed"));
    }
  }
  if result.is_ok() {
    if let Some(error) = read_error {
      result = Err(anyhow::anyhow!("read from the client: {error}"));
    } else if let Some(error) = worker_failure {
      result = Err(error);
    }
  }
  result
}

impl Server {
  fn handle_message(
    &mut self,
    message: &Value,
    out: &mut impl Write,
    pending: &mut HashMap<String, Pending>,
    workers: &mut Vec<JoinHandle<()>>,
    events: &Sender<MainEvent>,
  ) -> anyhow::Result<()> {
    let Some(object) = message.as_object() else {
      return Ok(());
    };
    let Some(method) = object.get("method").and_then(Value::as_str) else {
      return Ok(());
    };
    let id = object.get("id").cloned();
    match method {
      "initialize" => {
        if let Some(id) = id {
          match initialize_result(object.get("params")) {
            Ok(result) => rpc::write(out, &rpc::response(&id, &result))?,
            Err(error) => rpc::write(out, &rpc::error(&id, rpc::INTERNAL_ERROR, &error))?,
          }
        }
      }
      "ping" => {
        if let Some(id) = id {
          rpc::write(out, &rpc::response(&id, &json!({})))?;
        }
      }
      "tools/list" => {
        if let Some(id) = id {
          rpc::write(out, &rpc::response(&id, &tools_list(&self.model)))?;
        }
      }
      "tools/call" => {
        if let Some(id) = id {
          self.handle_tools_call(id, object.get("params"), out, pending, workers, events)?;
        }
      }
      "notifications/cancelled" => {
        if let Some(request_id) = object
          .get("params")
          .and_then(|params| params.get("requestId"))
        {
          let key = id_key(request_id);
          if let Some(request) = pending.remove(&key)
            && let Err(error) = request.cancel.send(WorkerInput::Cancel)
          {
            eprintln!("pi_subagent_mcp: cancel worker: {error}");
          }
        }
      }
      "notifications/initialized" => {}
      _ => {
        if let Some(id) = id {
          rpc::write(
            out,
            &rpc::error(&id, rpc::METHOD_NOT_FOUND, "Method not found"),
          )?;
        }
      }
    }
    Ok(())
  }

  fn parse_tool_call(
    &self,
    id: &Value,
    params: Option<&Value>,
    out: &mut impl Write,
  ) -> anyhow::Result<Option<(ToolCall, Option<Value>)>> {
    let Some(params) = params.and_then(Value::as_object) else {
      rpc::write(
        out,
        &rpc::error(id, rpc::INTERNAL_ERROR, "Invalid tools/call request"),
      )?;
      return Ok(None);
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
      rpc::write(
        out,
        &rpc::error(id, rpc::INTERNAL_ERROR, "Invalid tools/call request"),
      )?;
      return Ok(None);
    };
    let empty = Map::new();
    let arguments = match params.get("arguments") {
      None => &empty,
      Some(Value::Object(arguments)) => arguments,
      Some(_) => {
        rpc::write(
          out,
          &rpc::error(id, rpc::INTERNAL_ERROR, "Invalid tools/call request"),
        )?;
        return Ok(None);
      }
    };
    let call = match name {
      "run" => match validate_run(arguments) {
        Ok(input) => ToolCall::Run(input),
        Err(error) => {
          let text = format!(
            "MCP error {}: Input validation error: Invalid arguments for tool run: {error}",
            rpc::INVALID_PARAMS
          );
          rpc::write(out, &rpc::response(id, &tool_error(&text)))?;
          return Ok(None);
        }
      },
      "list_models" => ToolCall::ListModels,
      "list_sessions" => {
        let result = list_sessions_worker(&self.sessions_dir);
        rpc::write(out, &rpc::response(id, &result))?;
        return Ok(None);
      }
      other => {
        let text = format!("MCP error {}: Tool {other} not found", rpc::INVALID_PARAMS);
        rpc::write(out, &rpc::response(id, &tool_error(&text)))?;
        return Ok(None);
      }
    };
    let progress_token = params
      .get("_meta")
      .and_then(Value::as_object)
      .and_then(|meta| meta.get("progressToken"))
      .cloned();
    Ok(Some((call, progress_token)))
  }

  fn handle_tools_call(
    &self,
    id: Value,
    params: Option<&Value>,
    out: &mut impl Write,
    pending: &mut HashMap<String, Pending>,
    workers: &mut Vec<JoinHandle<()>>,
    events: &Sender<MainEvent>,
  ) -> anyhow::Result<()> {
    let Some((call, progress_token)) = self.parse_tool_call(&id, params, out)? else {
      return Ok(());
    };
    let key = id_key(&id);
    let progress_enabled = progress_token.is_some();
    let (cancel_tx, cancel_rx) = mpsc::channel::<WorkerInput>();
    pending.insert(
      key.clone(),
      Pending {
        id,
        progress_token,
        progress: 0,
        started: Instant::now(),
        cancel: cancel_tx.clone(),
      },
    );
    let worker_events = events.clone();
    let worker_key = key.clone();
    let handle = match call {
      ToolCall::Run(input) => match prepare_log(&self.log_dir) {
        Ok(log) => {
          let stdout_tx = cancel_tx.clone();
          let pi = self.pi.clone();
          let sessions_dir = self.sessions_dir.clone();
          let default_model = self.model.clone();
          thread::spawn(move || {
            let request = RunRequest {
              input,
              log,
              pi,
              sessions_dir,
              default_model,
              progress_enabled,
            };
            let result =
              run_tool_worker(&cancel_rx, stdout_tx, &worker_events, request, &worker_key);
            if let Err(error) = worker_events.send(MainEvent::Done {
              key: worker_key,
              result,
            }) {
              eprintln!("pi_subagent_mcp: deliver run result: {error}");
            }
          })
        }
        Err(error) => {
          if let Some(request) = pending.remove(&key) {
            rpc::write(
              out,
              &rpc::response(&request.id, &tool_error(&format!("{error:#}"))),
            )?;
          }
          return Ok(());
        }
      },
      ToolCall::ListModels => {
        let model = self.model.clone();
        let pi = self.pi.clone();
        thread::spawn(move || {
          let result = list_models_worker(&cancel_rx, &pi, &model);
          if let Err(error) = worker_events.send(MainEvent::Done {
            key: worker_key,
            result,
          }) {
            eprintln!("pi_subagent_mcp: deliver list_models result: {error}");
          }
        })
      }
    };
    workers.push(handle);
    Ok(())
  }
}

fn read_client(
  input: impl Read,
  events: &Sender<MainEvent>,
) {
  let mut reader = BufReader::new(input);
  let mut buf = Vec::new();
  loop {
    match rpc::read_line(&mut reader, &mut buf) {
      Ok(Some(line)) => {
        if line.is_empty() {
          continue;
        }
        match rpc::parse(line) {
          Ok(message) => {
            if events.send(MainEvent::Message(message)).is_err() {
              return;
            }
          }
          Err(error) => eprintln!("pi_subagent_mcp: ignore an unreadable client message: {error}"),
        }
      }
      Ok(None) => {
        if events.send(MainEvent::Eof).is_err() {
          return;
        }
        return;
      }
      Err(error) => {
        if events
          .send(MainEvent::ReadError(error.to_string()))
          .is_err()
        {
          return;
        }
        return;
      }
    }
  }
}

fn send_progress(
  key: &str,
  message: &str,
  pending: &mut HashMap<String, Pending>,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let Some(request) = pending.get_mut(key) else {
    return Ok(());
  };
  let Some(token) = request.progress_token.clone() else {
    return Ok(());
  };
  let progress = match request.progress.checked_add(1) {
    Some(progress) => {
      request.progress = progress;
      progress
    }
    None => request.progress,
  };
  let millis = request.started.elapsed().as_millis();
  let secs = millis.saturating_add(500) / 1_000;
  let text = format!("[{secs}s] {message}");
  rpc::write(
    out,
    &rpc::notification(
      "notifications/progress",
      &json!({"progressToken": token, "progress": progress, "message": text}),
    ),
  )
  .context("send a progress notification")
}

fn cancel_all(pending: &mut HashMap<String, Pending>) {
  for (_, request) in pending.drain() {
    if let Err(error) = request.cancel.send(WorkerInput::Cancel) {
      eprintln!("pi_subagent_mcp: cancel worker: {error}");
    }
  }
}

fn initialize_result(params: Option<&Value>) -> Result<Value, String> {
  let Some(params) = params.and_then(Value::as_object) else {
    return Err("Invalid initialize request".to_owned());
  };
  let Some(protocol) = params.get("protocolVersion").and_then(Value::as_str) else {
    return Err("Invalid initialize request".to_owned());
  };
  if !params.get("capabilities").is_some_and(Value::is_object) {
    return Err("Invalid initialize request".to_owned());
  }
  if !params.get("clientInfo").is_some_and(Value::is_object) {
    return Err("Invalid initialize request".to_owned());
  }
  let version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&protocol) {
    protocol
  } else {
    LATEST_PROTOCOL_VERSION
  };
  Ok(json!({
    "protocolVersion": version,
    "capabilities": {"tools": {"listChanged": true}},
    "serverInfo": {"name": SERVER_NAME, "version": SERVER_VERSION},
  }))
}

fn tools_list(model: &str) -> Value {
  json!({
    "tools": [
      {
        "name": "run",
        "title": "Run pi",
        "description": RUN_DESCRIPTION,
        "inputSchema": {
          "$schema": "http://json-schema.org/draft-07/schema#",
          "type": "object",
          "properties": {
            "prompt": {
              "type": "string",
              "minLength": 1,
              "description": "Self-contained task for pi",
            },
            "session_id": {
              "description": "Session ID to continue; omit to start a new session",
              "type": "string",
              "pattern": "^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$",
            },
            "cwd": {
              "description": "Absolute working directory; defaults to the project. Fixed when the session is created",
              "type": "string",
            },
            "read_only": {
              "description": "Only let pi read and search files (default false). Fixed when the session is created",
              "type": "boolean",
            },
            "model": {
              "description": format!("pi model, as provider/id (default {model}); see list_models. Fixed when the session is created"),
              "type": "string",
              "pattern": "^[^-\\s]\\S*$",
            },
            "thinking": {
              "description": "Thinking level; see list_models for what each model supports, as pi uses the nearest supported level. Defaults to pi's setting, or in a continued session to the level it last used",
              "type": "string",
              "enum": THINKING_LEVELS,
            },
          },
          "required": ["prompt"],
        },
        "annotations": {
          "readOnlyHint": false,
          "destructiveHint": true,
          "openWorldHint": true,
        },
        "execution": {"taskSupport": "forbidden"},
      },
      {
        "name": "list_models",
        "title": "List pi models",
        "description": LIST_MODELS_DESCRIPTION,
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": true},
        "execution": {"taskSupport": "forbidden"},
      },
      {
        "name": "list_sessions",
        "title": "List pi sessions",
        "description": LIST_SESSIONS_DESCRIPTION,
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": true},
        "execution": {"taskSupport": "forbidden"},
      },
    ],
  })
}

fn validate_run(arguments: &Map<String, Value>) -> Result<RunInput, String> {
  let mut errors = Vec::new();
  let prompt = match arguments.get("prompt") {
    None => {
      errors.push("Invalid input: expected string, received undefined at prompt".to_owned());
      None
    }
    Some(Value::String(prompt)) if prompt.is_empty() => {
      errors.push("Too small: expected string to have >=1 characters at prompt".to_owned());
      None
    }
    Some(Value::String(prompt)) => Some(prompt.clone()),
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected string, received {} at prompt",
        json_type(value)
      ));
      None
    }
  };
  let session_id = match arguments.get("session_id") {
    None => None,
    Some(Value::String(id)) if valid_session_id(id) => Some(id.clone()),
    Some(Value::String(_)) => {
      errors.push(
        "invalid session_id: use letters, numbers, '.', '_' or '-', starting and ending with a letter or number"
          .to_owned(),
      );
      None
    }
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected string, received {} at session_id",
        json_type(value)
      ));
      None
    }
  };
  let cwd = match arguments.get("cwd") {
    None => None,
    Some(Value::String(cwd)) => Some(cwd.clone()),
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected string, received {} at cwd",
        json_type(value)
      ));
      None
    }
  };
  let read_only = match arguments.get("read_only") {
    None => None,
    Some(Value::Bool(read_only)) => Some(*read_only),
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected boolean, received {} at read_only",
        json_type(value)
      ));
      None
    }
  };
  let model = match arguments.get("model") {
    None => None,
    Some(Value::String(model)) if valid_model(model) => Some(model.clone()),
    Some(Value::String(_)) => {
      errors.push("must be a model ID, not a flag at model".to_owned());
      None
    }
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected string, received {} at model",
        json_type(value)
      ));
      None
    }
  };
  let thinking = validate_thinking(arguments.get("thinking")).unwrap_or_else(|error| {
    errors.push(error);
    None
  });
  if !errors.is_empty() {
    return Err(errors.join("\n"));
  }
  let prompt = prompt.ok_or_else(|| "Invalid arguments for tool run".to_owned())?;
  Ok(RunInput {
    prompt,
    cwd,
    read_only,
    model,
    thinking,
    session_id,
  })
}

fn validate_thinking(value: Option<&Value>) -> Result<Option<String>, String> {
  match value {
    None => Ok(None),
    Some(Value::String(level)) if THINKING_LEVELS.contains(&level.as_str()) => {
      Ok(Some(level.clone()))
    }
    Some(Value::String(_)) => Err(format!(
      "must be one of {} at thinking",
      THINKING_LEVELS.join(", ")
    )),
    Some(value) => Err(format!(
      "Invalid input: expected string, received {} at thinking",
      json_type(value)
    )),
  }
}

fn valid_model(model: &str) -> bool {
  let mut chars = model.chars();
  let Some(first) = chars.next() else {
    return false;
  };
  !first.is_whitespace() && first != '-' && chars.all(|c| !c.is_whitespace())
}

fn json_type(value: &Value) -> &'static str {
  match value {
    Value::Null => "null",
    Value::Bool(_) => "boolean",
    Value::Number(_) => "number",
    Value::String(_) => "string",
    Value::Array(_) => "array",
    Value::Object(_) => "object",
  }
}

fn id_key(id: &Value) -> String {
  match id {
    Value::String(id) => format!("s:{id}"),
    Value::Number(id) => format!("n:{id}"),
    other => format!("j:{other}"),
  }
}

fn run_tool_worker(
  rx: &Receiver<WorkerInput>,
  stdout_tx: Sender<WorkerInput>,
  events: &Sender<MainEvent>,
  request: RunRequest,
  key: &str,
) -> Value {
  let log = request.log.clone();
  let execution = execute_run(rx, stdout_tx, events, key, request, &log);
  let result = execution.result;
  let session_id = execution.session_id;
  let resumable = session_id.as_deref().zip(execution.session_dir.as_deref());
  match result {
    Ok(text) => {
      if let Err(error) = append_log(&log, &format!("=== RESULT ===\n{text}")) {
        return tool_error(&format!("{error:#}"));
      }
      if let Some((id, dir)) = resumable
        && let Err(error) = touch_last_used(dir, id)
      {
        eprintln!("pi_subagent_mcp: update last-used time for {id}: {error:#}");
      }
      let text = if text.is_empty() {
        "(pi returned an empty answer)"
      } else {
        text.as_str()
      };
      let mut blocks = vec![json!({"type": "text", "text": text})];
      if let Some(id) = session_id {
        blocks.push(json!({"type": "text", "text": format!("session_id: {id}")}));
      }
      json!({"content": blocks})
    }
    Err(RunFailure::Aborted) => {
      if let Err(error) = append_log(&log, "The operation was aborted") {
        eprintln!("pi_subagent_mcp: log an aborted run: {error:#}");
      }
      let mut text = format!("The operation was aborted\nLog: {}", log.display());
      if let Some((id, _)) = resumable {
        text = format!("{text}\nsession_id: {id}");
      }
      tool_error(&text)
    }
    Err(RunFailure::Message(message)) => {
      if let Err(error) = append_log(&log, &message) {
        return tool_error(&format!("{error:#}"));
      }
      let mut text = format!("{message}\nLog: {}", log.display());
      if let Some((id, _)) = resumable {
        text = format!("{text}\nsession_id: {id}");
      }
      tool_error(&text)
    }
  }
}

fn execute_run(
  rx: &Receiver<WorkerInput>,
  stdout_tx: Sender<WorkerInput>,
  events: &Sender<MainEvent>,
  key: &str,
  request: RunRequest,
  log: &Path,
) -> RunExecution {
  let setup = match prepare_session(
    &request.input,
    &request.sessions_dir,
    &request.default_model,
  ) {
    Ok(setup) => setup,
    Err(error) => {
      return RunExecution {
        result: Err(RunFailure::Message(error)),
        session_id: None,
        session_dir: None,
      };
    }
  };
  let SessionSetup {
    id,
    dir,
    meta,
    lock,
    created,
  } = setup;
  let prompt = request.input.prompt;
  let thinking = request.input.thinking;
  let cwd = PathBuf::from(&meta.cwd);
  let mut child = match spawn_pi(&request.pi, &cwd, &meta, thinking.as_deref(), &id, &dir) {
    Ok(child) => child,
    Err(failure) => {
      drop(lock);
      return finalize_session(Err(failure), id, dir, created);
    }
  };
  let (Some(stdin), Some(stdout), Some(stderr)) =
    (child.stdin.take(), child.stdout.take(), child.stderr.take())
  else {
    stop_child(&mut child);
    drop(lock);
    return finalize_session(
      Err(RunFailure::Message(
        "pi started without piped stdio".to_owned(),
      )),
      id,
      dir,
      created,
    );
  };
  let stdout_handle = spawn_stdout_reader(stdout, stdout_tx);
  let stderr_handle = thread::spawn(move || read_stderr_tail(stderr));
  let (commands, outbox) = mpsc::channel();
  let commands_handle = thread::spawn(move || write_commands(stdin, &outbox));
  let prompt = json!({"id": PROMPT_ID, "type": "prompt", "message": prompt});
  let commands = commands.send(prompt).is_ok().then_some(commands);
  let started = Instant::now();
  let mut last = None;
  let drive = Drive {
    child: &mut child,
    commands,
    rx,
    events,
    key,
    log,
    progress_enabled: request.progress_enabled,
    started,
  };
  // Something pi started can keep its pipes open, so a stopped pi's readers aren't joined
  let result = match drive_pi(drive, &mut last) {
    LoopEnd::Canceled => Err(RunFailure::Aborted),
    LoopEnd::Failed(message) => Err(RunFailure::Message(message)),
    LoopEnd::Exited(status) => {
      let joined = join_pipe(stdout_handle, "read pi's stdout")
        .and_then(|()| join_pipe(commands_handle, "write to pi"));
      match joined {
        Ok(()) => {
          let stderr = String::from_utf8_lossy(&collect_output(stderr_handle)).into_owned();
          let stderr = if created {
            strip_new_session_warning(&stderr, &id)
          } else {
            stderr
          };
          finish_run(
            status,
            last.as_ref(),
            &limit_tail(&stderr, STDERR_MAX_CHARS),
          )
        }
        Err(failure) => Err(failure),
      }
    }
  };
  drop(lock);
  finalize_session(result, id, dir, created)
}

fn finalize_session(
  result: Result<String, RunFailure>,
  id: String,
  dir: PathBuf,
  created: bool,
) -> RunExecution {
  let saved = match saved_conversation(&dir, &id) {
    Ok(saved) => Some(saved),
    Err(error) => {
      eprintln!("pi_subagent_mcp: check session {id}: {error:#}");
      None
    }
  };
  if created && saved == Some(false) {
    remove_session_dir(&dir);
  }
  if saved == Some(true) {
    RunExecution {
      result,
      session_id: Some(id),
      session_dir: Some(dir),
    }
  } else {
    RunExecution {
      result,
      session_id: None,
      session_dir: None,
    }
  }
}

fn remove_session_dir(dir: &Path) {
  if let Err(error) = fs::remove_dir_all(dir) {
    eprintln!(
      "pi_subagent_mcp: remove session folder {}: {error}",
      dir.display()
    );
  }
}

fn strip_new_session_warning(
  stderr: &str,
  id: &str,
) -> String {
  let warning = format!(
    "Warning: No project session found with id '{id}'; creating a new session with that id."
  );
  let mut kept = Vec::new();
  for line in stderr.lines() {
    if line.trim_end() != warning {
      kept.push(line);
    }
  }
  kept.join("\n")
}

fn join_pipe(
  handle: JoinHandle<io::Result<()>>,
  action: &str,
) -> Result<(), RunFailure> {
  match handle.join() {
    Ok(Ok(())) => Ok(()),
    Ok(Err(error)) => Err(RunFailure::Message(format!("{action}: {error}"))),
    Err(_) => Err(RunFailure::Message(format!("{action}: thread failed"))),
  }
}

/// Writes commands to pi until their sender is dropped, then closes its stdin, on which pi
/// exits. A pi that has exited already says why in its status and stderr.
fn write_commands(
  mut stdin: ChildStdin,
  commands: &Receiver<Value>,
) -> io::Result<()> {
  for command in commands {
    match rpc::write(&mut stdin, &command) {
      Ok(()) => {}
      Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
      Err(error) => return Err(error),
    }
  }
  Ok(())
}

fn resolve_cwd(cwd: Option<String>) -> Result<PathBuf, RunFailure> {
  let raw = if let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) {
    PathBuf::from(cwd)
  } else if let Some(dir) = std::env::var_os("CLAUDE_PROJECT_DIR").filter(|dir| !dir.is_empty()) {
    PathBuf::from(dir)
  } else {
    std::env::current_dir()
      .map_err(|error| RunFailure::Message(format!("get current directory: {error}")))?
  };
  normalize_cwd(&raw).map_err(RunFailure::Message)
}

fn normalize_cwd(raw: &Path) -> Result<PathBuf, String> {
  let absolute =
    std::path::absolute(raw).map_err(|error| format!("resolve cwd {}: {error}", raw.display()))?;
  Ok(dunce::canonicalize(&absolute).unwrap_or(absolute))
}

fn session_dir(
  sessions_dir: &Path,
  id: &str,
) -> PathBuf {
  sessions_dir.join(id)
}

fn session_meta_path(dir: &Path) -> PathBuf {
  dir.join(META_FILE)
}

fn session_lock_path(dir: &Path) -> PathBuf {
  dir.join(LOCK_FILE)
}

fn valid_session_id(id: &str) -> bool {
  let ends = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
  id.len() <= 128
    && ends(id.chars().next())
    && ends(id.chars().last())
    && id
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    && !id.contains("..")
}

fn read_session_meta(dir: &Path) -> anyhow::Result<SessionMeta> {
  let path = session_meta_path(dir);
  let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
  serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

fn write_session_meta(
  dir: &Path,
  meta: &SessionMeta,
) -> anyhow::Result<()> {
  let path = session_meta_path(dir);
  let mut options = OpenOptions::new();
  options.create(true).truncate(true).write(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  let mut file = options
    .open(&path)
    .with_context(|| format!("open {}", path.display()))?;
  let text = serde_json::to_vec(meta).context("encode session metadata")?;
  file
    .write_all(&text)
    .with_context(|| format!("write {}", path.display()))?;
  file
    .sync_all()
    .with_context(|| format!("flush {}", path.display()))
}

fn create_session_dir(sessions_dir: &Path) -> anyhow::Result<(String, PathBuf)> {
  create_private_dir(sessions_dir)?;
  let mut builder = tempfile::Builder::new();
  builder.prefix("session-").rand_bytes(12);
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    builder.permissions(fs::Permissions::from_mode(0o700));
  }
  let temp = builder
    .tempdir_in(sessions_dir)
    .with_context(|| format!("create a session folder in {}", sessions_dir.display()))?;
  let dir = temp.keep();
  let id = dir
    .file_name()
    .and_then(|name| name.to_str())
    .map(str::to_owned)
    .ok_or_else(|| anyhow::anyhow!("session folder has no UTF-8 name"))?;
  if !valid_session_id(&id) {
    anyhow::bail!("created session folder has an invalid id: {id}");
  }
  Ok((id, dir))
}

fn find_session_file(
  dir: &Path,
  id: &str,
) -> anyhow::Result<Option<PathBuf>> {
  let prefix = format!("_{id}.jsonl");
  let entries = fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))?;
  for entry in entries {
    let entry = entry?;
    let name = entry.file_name();
    if name.to_str().is_some_and(|name| name.ends_with(&prefix)) {
      return Ok(Some(entry.path()));
    }
  }
  Ok(None)
}

fn read_session_header_cwd(
  path: &Path,
  id: &str,
) -> anyhow::Result<String> {
  let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
  let mut reader = BufReader::new(file);
  let mut line = String::new();
  reader
    .read_line(&mut line)
    .with_context(|| format!("read {}", path.display()))?;
  let header: Value = serde_json::from_str(line.trim())
    .with_context(|| format!("parse session header in {}", path.display()))?;
  if header.get("type").and_then(Value::as_str) != Some("session") {
    anyhow::bail!("{} is not a pi session header", path.display());
  }
  if header.get("id").and_then(Value::as_str) != Some(id) {
    anyhow::bail!("{} has a different session id", path.display());
  }
  let cwd = header
    .get("cwd")
    .and_then(Value::as_str)
    .ok_or_else(|| anyhow::anyhow!("{} has no cwd", path.display()))?;
  Ok(cwd.to_owned())
}

fn has_saved_conversation(path: &Path) -> anyhow::Result<bool> {
  let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
  let mut reader = BufReader::new(file);
  let mut line = Vec::new();
  let mut first = true;
  loop {
    match rpc::read_line(&mut reader, &mut line) {
      Ok(Some(line)) => {
        if first {
          first = false;
          continue;
        }
        let Ok(entry) = rpc::parse(line) else {
          continue;
        };
        if entry.get("type").and_then(Value::as_str) == Some("message")
          && let Some(role) = entry.pointer("/message/role").and_then(Value::as_str)
          && matches!(role, "user" | "assistant")
        {
          return Ok(true);
        }
      }
      Ok(None) => return Ok(false),
      Err(error) => {
        return Err(error).with_context(|| format!("read {}", path.display()));
      }
    }
  }
}

fn saved_conversation(
  dir: &Path,
  id: &str,
) -> anyhow::Result<bool> {
  match find_session_file(dir, id)? {
    Some(path) => has_saved_conversation(&path),
    None => Ok(false),
  }
}

fn prepare_session(
  input: &RunInput,
  sessions_dir: &Path,
  default_model: &str,
) -> Result<SessionSetup, String> {
  if let Some(id) = input.session_id.as_deref() {
    return resume_session(input, sessions_dir, id);
  }
  let cwd = resolve_cwd(input.cwd.clone()).map_err(|failure| match failure {
    RunFailure::Aborted => "aborted".to_owned(),
    RunFailure::Message(error) => error,
  })?;
  let cwd = cwd.to_string_lossy().into_owned();
  let model = input
    .model
    .clone()
    .unwrap_or_else(|| default_model.to_owned());
  let read_only = input.read_only.unwrap_or(false);
  let label = short_text(&input.prompt);
  let meta = SessionMeta {
    cwd,
    model,
    read_only,
    label,
  };
  let (id, dir) =
    create_session_dir(sessions_dir).map_err(|error| format!("create session: {error:#}"))?;
  let lock_path = session_lock_path(&dir);
  let lock = match open_lock(&lock_path) {
    Ok(lock) => lock,
    Err(error) => {
      remove_session_dir(&dir);
      return Err(format!("create session lock: {error:#}"));
    }
  };
  if let Err(error) = try_lock_session(&lock, &id) {
    drop(lock);
    remove_session_dir(&dir);
    return Err(error);
  }
  if let Err(error) = write_session_meta(&dir, &meta) {
    drop(lock);
    remove_session_dir(&dir);
    return Err(format!("create session metadata: {error:#}"));
  }
  Ok(SessionSetup {
    id,
    dir,
    meta,
    lock,
    created: true,
  })
}

fn resume_session(
  input: &RunInput,
  sessions_dir: &Path,
  id: &str,
) -> Result<SessionSetup, String> {
  if !valid_session_id(id) {
    return Err(
      "invalid session_id: use letters, numbers, '.', '_' or '-', starting and ending with a letter or number"
        .to_owned(),
    );
  }
  let dir = session_dir(sessions_dir, id);
  if !dir.is_dir() {
    return Err(format!("session {id} not found"));
  }
  let meta = read_session_meta(&dir).map_err(|error| format!("session {id}: {error:#}"))?;
  let Some(path) =
    find_session_file(&dir, id).map_err(|error| format!("session {id}: {error:#}"))?
  else {
    return Err(format!("session {id} has no saved pi conversation"));
  };
  if !has_saved_conversation(&path).map_err(|error| format!("session {id}: {error:#}"))? {
    return Err(format!("session {id} has no saved pi conversation"));
  }
  let header_cwd =
    read_session_header_cwd(&path, id).map_err(|error| format!("session {id}: {error:#}"))?;
  if header_cwd != meta.cwd {
    return Err(format!(
      "session {id} cwd does not match its metadata (stored {}, header {header_cwd})",
      meta.cwd
    ));
  }
  if let Some(cwd) = input.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
    let wanted = normalize_cwd(Path::new(cwd))
      .map(|path| path.to_string_lossy().into_owned())
      .map_err(|error| format!("session {id}: {error}"))?;
    if wanted != meta.cwd {
      return Err(format!(
        "cwd does not match session {id}: stored {}, given {wanted}",
        meta.cwd
      ));
    }
  }
  if let Some(read_only) = input.read_only
    && read_only != meta.read_only
  {
    return Err(format!(
      "read_only does not match session {id}: stored {}, given {read_only}",
      meta.read_only
    ));
  }
  if let Some(model) = input.model.as_deref()
    && model != meta.model
  {
    return Err(format!(
      "model does not match session {id}: stored {}, given {model}",
      meta.model
    ));
  }
  let lock_path = session_lock_path(&dir);
  let lock = open_lock(&lock_path).map_err(|error| format!("{error:#}"))?;
  try_lock_session(&lock, id)?;
  Ok(SessionSetup {
    id: id.to_owned(),
    dir,
    meta,
    lock,
    created: false,
  })
}

fn try_lock_session(
  lock: &File,
  id: &str,
) -> Result<(), String> {
  match lock.try_lock() {
    Ok(()) => Ok(()),
    Err(TryLockError::WouldBlock) => Err(format!("session {id} is busy")),
    Err(TryLockError::Error(error)) => Err(format!("lock session {id}: {error}")),
  }
}

fn open_lock(path: &Path) -> anyhow::Result<File> {
  let mut options = OpenOptions::new();
  options.create(true).read(true).write(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  options
    .open(path)
    .with_context(|| format!("open {}", path.display()))
}

fn pi_args(
  id: &str,
  session_dir: &Path,
  meta: &SessionMeta,
  thinking: Option<&str>,
) -> Vec<String> {
  let mut args = vec![
    "--mode".to_owned(),
    "rpc".to_owned(),
    "--session-dir".to_owned(),
    session_dir.to_string_lossy().into_owned(),
    "--session-id".to_owned(),
    id.to_owned(),
    "--model".to_owned(),
    meta.model.clone(),
  ];
  if let Some(level) = thinking {
    args.extend(["--thinking".to_owned(), level.to_owned()]);
  }
  if meta.read_only {
    args.extend([
      "--tools".to_owned(),
      "read,grep,find,ls".to_owned(),
      "--no-mcp".to_owned(),
    ]);
  }
  args
}

fn spawn_pi(
  pi: &Path,
  cwd: &Path,
  meta: &SessionMeta,
  thinking: Option<&str>,
  id: &str,
  session_dir: &Path,
) -> Result<Child, RunFailure> {
  let mut command = Command::new(pi);
  command.args(pi_args(id, session_dir, meta, thinking));
  command
    .current_dir(cwd)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  command
    .spawn()
    .map_err(|error| RunFailure::Message(format!("start pi in {}: {error}", cwd.display())))
}

fn spawn_stdout_reader(
  stdout: impl Read + Send + 'static,
  stdout_tx: Sender<WorkerInput>,
) -> JoinHandle<io::Result<()>> {
  thread::spawn(move || -> io::Result<()> {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let result = loop {
      match rpc::read_line(&mut reader, &mut buf) {
        Ok(Some(line)) => {
          if line.is_empty() {
            continue;
          }
          let event = match rpc::parse(line) {
            Ok(event) => event,
            Err(error) => {
              eprintln!("pi_subagent_mcp: ignore an unreadable line from pi: {error}");
              continue;
            }
          };
          if stdout_tx.send(WorkerInput::Event(event)).is_err() {
            break Err(io::Error::new(io::ErrorKind::BrokenPipe, "worker stopped"));
          }
        }
        Ok(None) => break Ok(()),
        Err(error) => break Err(error),
      }
    };
    let sent = stdout_tx
      .send(WorkerInput::StdoutEof)
      .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "worker stopped"));
    result.and(sent)
  })
}

struct Drive<'a> {
  child: &'a mut Child,
  /// Dropped once pi has nothing left to do, which closes its stdin.
  commands: Option<Sender<Value>>,
  rx: &'a Receiver<WorkerInput>,
  events: &'a Sender<MainEvent>,
  key: &'a str,
  log: &'a Path,
  progress_enabled: bool,
  started: Instant,
}

fn drive_pi(
  drive: Drive,
  last: &mut Option<Value>,
) -> LoopEnd {
  let Drive {
    child,
    mut commands,
    rx,
    events,
    key,
    log,
    progress_enabled,
    started,
  } = drive;
  let mut accepted = false;
  let mut deadline = if progress_enabled {
    started.checked_add(HEARTBEAT)
  } else {
    None
  };
  let mut current = "starting".to_owned();
  let mut status = None;
  let mut stdout_closed = false;
  loop {
    if progress_enabled && deadline.is_some_and(|at| Instant::now() >= at) {
      if events
        .send(MainEvent::Progress {
          key: key.to_owned(),
          message: current.clone(),
        })
        .is_err()
      {
        stop_child(child);
        return LoopEnd::Canceled;
      }
      deadline = deadline.and_then(|at| at.checked_add(HEARTBEAT));
    }
    if status.is_none() {
      match child.try_wait() {
        Ok(Some(exit)) => status = Some(exit),
        Ok(None) => {}
        Err(error) => {
          stop_child(child);
          return LoopEnd::Failed(format!("wait for pi: {error}"));
        }
      }
    }
    if stdout_closed && let Some(exit) = status {
      return LoopEnd::Exited(exit);
    }
    let timeout = loop_timeout(progress_enabled, deadline, stdout_closed);
    let input = match timeout {
      Some(timeout) => match rx.recv_timeout(timeout) {
        Ok(input) => Some(input),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => {
          stop_child(child);
          return LoopEnd::Canceled;
        }
      },
      None => {
        if let Ok(input) = rx.recv() {
          Some(input)
        } else {
          stop_child(child);
          return LoopEnd::Canceled;
        }
      }
    };
    let Some(input) = input else {
      continue;
    };
    match input {
      WorkerInput::Event(event) => {
        converse(&event, &mut commands, &mut accepted, last);
        if let Some(message) = note_event(&event, last) {
          if let Err(error) = append_log(log, &message) {
            stop_child(child);
            return LoopEnd::Failed(format!("{error:#}"));
          }
          current = message;
          if events
            .send(MainEvent::Progress {
              key: key.to_owned(),
              message: current.clone(),
            })
            .is_err()
          {
            stop_child(child);
            return LoopEnd::Canceled;
          }
        }
      }
      WorkerInput::StdoutEof => stdout_closed = true,
      WorkerInput::Cancel => {
        stop_child(child);
        return LoopEnd::Canceled;
      }
    }
  }
}

/// Pi's side of the RPC protocol that needs a reaction: ends the conversation once the prompt
/// is dealt with, and cancels dialogs, which would block pi forever.
fn converse(
  event: &Value,
  commands: &mut Option<Sender<Value>>,
  accepted: &mut bool,
  last: &mut Option<Value>,
) {
  let field = |key: &str| event.get(key).and_then(Value::as_str);
  match field("type") {
    Some("response") if field("id") == Some(PROMPT_ID) => {
      if event.get("success").and_then(Value::as_bool) != Some(true) {
        *last = Some(json!({"stopReason": "error", "errorMessage": field("error")}));
        *commands = None;
      } else if event.pointer("/data/disposition").and_then(Value::as_str) == Some("handled") {
        *commands = None;
      } else {
        *accepted = true;
      }
    }
    // An extension can start a run of its own before the prompt
    Some("agent_settled") if *accepted => *commands = None,
    Some("extension_ui_request")
      if matches!(
        field("method"),
        Some("select" | "confirm" | "input" | "editor")
      ) =>
    {
      let answer =
        json!({"type": "extension_ui_response", "id": event.get("id"), "cancelled": true});
      if let Some(commands) = commands
        && let Err(error) = commands.send(answer)
      {
        eprintln!("pi_subagent_mcp: cancel a dialog of pi: {error}");
      }
    }
    _ => {}
  }
}

fn loop_timeout(
  progress_enabled: bool,
  deadline: Option<Instant>,
  stdout_closed: bool,
) -> Option<Duration> {
  let heartbeat = if progress_enabled {
    deadline.map(|at| at.saturating_duration_since(Instant::now()))
  } else {
    None
  };
  if stdout_closed {
    Some(heartbeat.map_or(POLL, |wait| wait.min(POLL)))
  } else {
    heartbeat
  }
}

fn note_event(
  event: &Value,
  last: &mut Option<Value>,
) -> Option<String> {
  if event.get("type").and_then(Value::as_str) == Some("message_end")
    && event.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
    && let Some(message) = event.get("message")
  {
    *last = Some(message.clone());
  }
  describe(event)
}

fn describe(event: &Value) -> Option<String> {
  match event.get("type").and_then(Value::as_str)? {
    "agent_start" => Some("started".to_owned()),
    "tool_execution_start" => {
      let args = match event.get("args") {
        None | Some(Value::Null) => "{}".to_owned(),
        Some(args) => {
          let value = match args {
            Value::Object(map) => {
              let keys = ["command", "path", "pattern"];
              keys
                .iter()
                .find_map(|key| map.get(*key).filter(|value| !value.is_null()))
                .unwrap_or(args)
            }
            _ => args,
          };
          short_value(value)
        }
      };
      let name = js_display(event.get("toolName"));
      Some(format!("{name}: {args}"))
    }
    "tool_execution_end" => {
      let failed = event
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
      if failed {
        let name = js_display(event.get("toolName"));
        Some(format!("{name} failed"))
      } else {
        None
      }
    }
    "message_end" => {
      let message_role = event.pointer("/message/role").and_then(Value::as_str);
      let stop_reason = event.pointer("/message/stopReason").and_then(Value::as_str);
      if message_role != Some("assistant") || stop_reason != Some("toolUse") {
        return None;
      }
      let text = event.get("message").map_or_default(text_of);
      let short = short_text(&text);
      if short.is_empty() { None } else { Some(short) }
    }
    _ => None,
  }
}

fn js_display(value: Option<&Value>) -> String {
  match value {
    None => "undefined".to_owned(),
    Some(Value::String(text)) => text.clone(),
    Some(Value::Null) => "null".to_owned(),
    Some(Value::Bool(value)) => value.to_string(),
    Some(Value::Number(value)) => value.to_string(),
    Some(value @ (Value::Array(_) | Value::Object(_))) => value.to_string(),
  }
}

fn short_value(value: &Value) -> String {
  match value {
    Value::String(text) => short_text(text),
    other => short_text(&other.to_string()),
  }
}

fn short_text(text: &str) -> String {
  let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
  if collapsed.chars().count() > SHORT_MAX_CHARS {
    let prefix: String = collapsed
      .chars()
      .take(SHORT_MAX_CHARS.saturating_sub(3))
      .collect();
    format!("{prefix}...")
  } else {
    collapsed
  }
}

fn text_of(message: &Value) -> String {
  let mut text = String::new();
  let Some(content) = message.get("content").and_then(Value::as_array) else {
    return text;
  };
  let mut first = true;
  for block in content {
    if block.get("type").and_then(Value::as_str) != Some("text") {
      continue;
    }
    if !first {
      text.push('\n');
    }
    first = false;
    text.push_str(block.get("text").and_then(Value::as_str).unwrap_or(""));
  }
  text
}

fn finish_run(
  status: ExitStatus,
  last: Option<&Value>,
  stderr: &str,
) -> Result<String, RunFailure> {
  let stop_reason = last
    .and_then(|message| message.get("stopReason"))
    .and_then(Value::as_str);
  let acceptable = last.is_some() && !matches!(stop_reason, Some("error" | "aborted" | "length"));
  if status.success() && acceptable {
    return Ok(last.map_or_default(text_of));
  }
  let reason = match last.and_then(|message| message.get("stopReason")) {
    None | Some(Value::Null) => match status.code() {
      Some(code) => format!("exit {code}"),
      None => "exit null".to_owned(),
    },
    Some(Value::String(reason)) => reason.clone(),
    Some(other) => js_display(Some(other)),
  };
  let last_error = last
    .and_then(|message| message.get("errorMessage"))
    .and_then(Value::as_str)
    .filter(|error| !error.is_empty());
  let stderr_trim = stderr.trim();
  let last_text = last.map_or_default(text_of);
  let why = if let Some(error) = last_error {
    error.to_owned()
  } else if !stderr_trim.is_empty() {
    stderr_trim.to_owned()
  } else if !last_text.is_empty() {
    last_text
  } else {
    "no response".to_owned()
  };
  Err(RunFailure::Message(format!("pi failed ({reason}): {why}")))
}

fn read_stderr_tail(mut stderr: impl Read) -> io::Result<Vec<u8>> {
  let mut tail = Vec::new();
  let mut chunk = [0u8; 8_192];
  loop {
    let read = stderr.read(&mut chunk)?;
    if read == 0 {
      break;
    }
    if let Some(part) = chunk.get(..read) {
      tail.extend_from_slice(part);
    }
    if tail.len() > STDERR_MAX_BYTES {
      let excess = tail.len() - STDERR_MAX_BYTES;
      tail.drain(..excess);
    }
  }
  Ok(tail)
}

fn limit_tail(
  text: &str,
  limit: usize,
) -> String {
  let count = text.chars().count();
  if count > limit {
    text.chars().skip(count - limit).collect()
  } else {
    text.to_owned()
  }
}

fn list_models_worker(
  rx: &Receiver<WorkerInput>,
  pi: &Path,
  model: &str,
) -> Value {
  let mut command = Command::new(pi);
  command
    .args(["--mode", "rpc", "--no-session", "--no-mcp"])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  let mut child = match command.spawn() {
    Ok(child) => child,
    Err(error) => {
      return tool_error(&format!("list pi models failed: {error}"));
    }
  };
  let (Some(mut stdin), Some(stdout), Some(stderr)) =
    (child.stdin.take(), child.stdout.take(), child.stderr.take())
  else {
    stop_child(&mut child);
    return tool_error("list pi models failed: pi started without piped stdio");
  };
  if let Err(error) = rpc::write(&mut stdin, &json!({"type": "get_available_models"}))
    && error.kind() != io::ErrorKind::BrokenPipe
  {
    stop_child(&mut child);
    return tool_error(&format!("list pi models failed: ask pi: {error}"));
  }
  // Pi answers, then exits
  drop(stdin);
  let stdout_handle = thread::spawn(move || read_all(stdout));
  let stderr_handle = thread::spawn(move || read_all(stderr));
  let started = Instant::now();
  // Something pi started can keep its pipes open, so a stopped pi's readers aren't joined
  let status = loop {
    match child.try_wait() {
      Ok(Some(status)) => break status,
      Ok(None) => {}
      Err(error) => {
        stop_child(&mut child);
        return tool_error(&format!("list pi models failed: wait for pi: {error}"));
      }
    }
    if started.elapsed() >= LIST_MODELS_TIMEOUT {
      stop_child(&mut child);
      return tool_error(&format!(
        "list pi models failed: no answer after {}s",
        LIST_MODELS_TIMEOUT.as_secs()
      ));
    }
    match rx.recv_timeout(POLL) {
      Ok(WorkerInput::Cancel) | Err(RecvTimeoutError::Disconnected) => {
        stop_child(&mut child);
        return tool_error("list pi models failed: The operation was aborted");
      }
      Ok(WorkerInput::Event(_) | WorkerInput::StdoutEof) | Err(RecvTimeoutError::Timeout) => {}
    }
  };
  let stdout_bytes = collect_output(stdout_handle);
  let stderr_bytes = collect_output(stderr_handle);
  let stderr = String::from_utf8_lossy(&stderr_bytes);
  let stderr = stderr.trim();
  let models = if status.success() {
    available_models(&stdout_bytes)
  } else {
    None
  };
  let Some(models) = models else {
    let why = if stderr.is_empty() {
      "pi gave no answer"
    } else {
      stderr
    };
    return tool_error(&format!("list pi models failed: {why}"));
  };
  let models = if !models.is_empty() {
    models_table(&models)
  } else if !stderr.is_empty() {
    stderr.to_owned()
  } else {
    "(pi listed no models)".to_owned()
  };
  tool_text(&format!("Default: {model}\n\n{models}"))
}

/// The models in pi's `get_available_models` response; pi may print other events around it.
fn available_models(stdout: &[u8]) -> Option<Vec<Value>> {
  for line in stdout.split(|byte| *byte == b'\n') {
    let Ok(event) = rpc::parse(line) else {
      continue;
    };
    if event.get("command").and_then(Value::as_str) == Some("get_available_models") {
      return event.pointer("/data/models")?.as_array().cloned();
    }
  }
  None
}

fn models_table(models: &[Value]) -> String {
  let mut rows = vec![["model", "context", "max-out", "images", "thinking"].map(str::to_owned)];
  for model in models {
    let images = model
      .get("input")
      .and_then(Value::as_array)
      .is_some_and(|input| input.iter().any(|kind| kind == "image"));
    rows.push([
      format!(
        "{}/{}",
        js_display(model.get("provider")),
        js_display(model.get("id"))
      ),
      js_display(model.get("contextWindow")),
      js_display(model.get("maxTokens")),
      if images { "yes" } else { "no" }.to_owned(),
      thinking_levels(model).join(","),
    ]);
  }
  let width = rows
    .iter()
    .map(|[name, ..]| name.chars().count())
    .max()
    .unwrap_or_default();
  let mut lines = Vec::new();
  for [name, context, max_out, images, thinking] in &rows {
    lines.push(format!(
      "{name:<width$}  {context:<8}  {max_out:<8}  {images:<6}  {thinking}"
    ));
  }
  lines.join("\n")
}

/// Mirrors pi's `getSupportedThinkingLevels`, as its RPC only answers for the selected model:
/// a level mapped to null is unsupported, and `xhigh` and `max` must be mapped.
fn thinking_levels(model: &Value) -> Vec<&'static str> {
  if model.get("reasoning").and_then(Value::as_bool) != Some(true) {
    return vec!["off"];
  }
  let map = model.get("thinkingLevelMap");
  let mut levels = Vec::new();
  for level in THINKING_LEVELS {
    let supported = match map.and_then(|map| map.get(level)) {
      Some(mapped) => !mapped.is_null(),
      None => !matches!(level, "xhigh" | "max"),
    };
    if supported {
      levels.push(level);
    }
  }
  levels
}

fn read_all(mut reader: impl Read) -> io::Result<Vec<u8>> {
  let mut bytes = Vec::new();
  reader.read_to_end(&mut bytes)?;
  Ok(bytes)
}

fn collect_output(handle: JoinHandle<io::Result<Vec<u8>>>) -> Vec<u8> {
  match handle.join() {
    Ok(Ok(bytes)) => bytes,
    Ok(Err(error)) => {
      eprintln!("pi_subagent_mcp: read pi output: {error}");
      Vec::new()
    }
    Err(_) => {
      eprintln!("pi_subagent_mcp: pi output reader failed");
      Vec::new()
    }
  }
}

/// Asks pi to stop, so it can stop the commands it runs, then kills it.
fn stop_child(child: &mut Child) {
  // Never signal a pid that has been reaped: it may belong to another process
  if let Ok(Some(_)) = child.try_wait() {
    return;
  }
  if let Err(error) = terminate(child) {
    eprintln!("pi_subagent_mcp: stop pi: {error:#}");
  }
  let started = Instant::now();
  while started.elapsed() < STOP_GRACE {
    if let Ok(Some(_)) = child.try_wait() {
      return;
    }
    thread::sleep(POLL);
  }
  if let Err(error) = child.kill().and_then(|()| child.wait().map(drop)) {
    eprintln!("pi_subagent_mcp: kill pi: {error}");
  }
}

#[cfg(unix)]
fn terminate(child: &Child) -> anyhow::Result<()> {
  let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id())?);
  nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).context("send SIGTERM")
}

/// Windows has no SIGTERM, and the `pi` wrapper runs pi as a child there, so end the tree.
#[cfg(windows)]
fn terminate(child: &Child) -> anyhow::Result<()> {
  let output = Command::new("taskkill")
    .args(["/T", "/F", "/PID", &child.id().to_string()])
    .output()
    .context("run taskkill")?;
  if !output.status.success() {
    anyhow::bail!("taskkill exited with {}", output.status);
  }
  Ok(())
}

fn prepare_log(log_dir: &Path) -> anyhow::Result<PathBuf> {
  create_private_dir(log_dir)?;
  let millis = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .context("read the system clock")?
    .as_millis();
  Ok(log_dir.join(format!("mcp-{millis}-{}.log", std::process::id())))
}

#[cfg(unix)]
fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
  use std::os::unix::fs::DirBuilderExt;

  let mut builder = std::fs::DirBuilder::new();
  builder.recursive(true).mode(0o700);
  builder
    .create(dir)
    .with_context(|| format!("create {}", dir.display()))
}

#[cfg(not(unix))]
fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
  std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))
}

fn append_log(
  path: &Path,
  message: &str,
) -> anyhow::Result<()> {
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .context("read the system clock")?;
  let line = format!("{} {message}\n", clock_hms(now));
  let mut options = OpenOptions::new();
  options.create(true).append(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  let mut file = options
    .open(path)
    .with_context(|| format!("open {}", path.display()))?;
  file
    .write_all(line.as_bytes())
    .with_context(|| format!("write {}", path.display()))?;
  file
    .flush()
    .with_context(|| format!("flush {}", path.display()))
}

fn clock_hms(since_epoch: Duration) -> String {
  let seconds = since_epoch.as_secs();
  let day = seconds % 86_400;
  let hours = day / 3_600;
  let minutes = (day % 3_600) / 60;
  let seconds = day % 60;
  format!("{hours:02}:{minutes:02}:{seconds:02}Z")
}

fn touch_last_used(
  dir: &Path,
  id: &str,
) -> anyhow::Result<()> {
  let path = find_session_file(dir, id)?
    .ok_or_else(|| anyhow::anyhow!("session {id} has no saved pi conversation"))?;
  let file = OpenOptions::new()
    .write(true)
    .open(&path)
    .with_context(|| format!("open {}", path.display()))?;
  let now = SystemTime::now();
  file
    .set_times(fs::FileTimes::new().set_accessed(now).set_modified(now))
    .with_context(|| format!("touch {}", path.display()))
}

fn list_sessions_worker(sessions_dir: &Path) -> Value {
  let entries = match fs::read_dir(sessions_dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return tool_text("No sessions."),
    Err(error) => return tool_error(&format!("list sessions: {error}")),
  };
  let now = SystemTime::now();
  let mut sessions = Vec::new();
  for entry in entries {
    let entry = match entry {
      Ok(entry) => entry,
      Err(error) => {
        eprintln!("pi_subagent_mcp: skip unreadable sessions entry: {error}");
        continue;
      }
    };
    let name = entry.file_name();
    let Some(id) = name.to_str() else {
      eprintln!(
        "pi_subagent_mcp: skip non-UTF-8 session folder {}",
        name.display()
      );
      continue;
    };
    if !valid_session_id(id) {
      eprintln!("pi_subagent_mcp: skip invalid session folder {id:?}");
      continue;
    }
    let dir = entry.path();
    let meta = match read_session_meta(&dir) {
      Ok(meta) => meta,
      Err(error) => {
        eprintln!("pi_subagent_mcp: skip session {id}: {error:#}");
        continue;
      }
    };
    let jsonl = match find_session_file(&dir, id) {
      Ok(Some(path)) => path,
      Ok(None) => {
        eprintln!("pi_subagent_mcp: skip session {id}: session {id} has no saved pi conversation");
        continue;
      }
      Err(error) => {
        eprintln!("pi_subagent_mcp: skip session {id}: {error:#}");
        continue;
      }
    };
    match has_saved_conversation(&jsonl) {
      Ok(true) => {}
      Ok(false) => {
        eprintln!("pi_subagent_mcp: skip session {id}: no saved pi conversation");
        continue;
      }
      Err(error) => {
        eprintln!("pi_subagent_mcp: skip session {id}: {error:#}");
        continue;
      }
    }
    let header_cwd = match read_session_header_cwd(&jsonl, id) {
      Ok(cwd) => cwd,
      Err(error) => {
        eprintln!("pi_subagent_mcp: skip session {id}: {error:#}");
        continue;
      }
    };
    if header_cwd != meta.cwd {
      eprintln!("pi_subagent_mcp: skip session {id}: cwd does not match its metadata");
      continue;
    }
    let modified = match fs::metadata(&jsonl).and_then(|meta| meta.modified()) {
      Ok(modified) => modified,
      Err(error) => {
        eprintln!("pi_subagent_mcp: skip session {id}: {error}");
        continue;
      }
    };
    let last_used_secs_ago = now.duration_since(modified).map_or(0, |age| age.as_secs());
    sessions.push((
      modified,
      json!({
        "session_id": id,
        "label": meta.label,
        "cwd": meta.cwd,
        "model": meta.model,
        "read_only": meta.read_only,
        "last_used_secs_ago": last_used_secs_ago,
      }),
    ));
  }
  sessions.sort_by_key(|session| Reverse(session.0));
  sessions.truncate(SESSIONS_LIST_LIMIT);
  let list = sessions
    .into_iter()
    .map(|(_, value)| value)
    .collect::<Vec<_>>();
  match serde_json::to_string_pretty(&list) {
    Ok(text) => tool_text(&text),
    Err(error) => tool_error(&format!("list sessions: {error}")),
  }
}

fn tool_text(text: &str) -> Value {
  json!({"content": [{"type": "text", "text": text}]})
}

fn tool_error(text: &str) -> Value {
  json!({"content": [{"type": "text", "text": text}], "isError": true})
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn lists_the_tools_with_the_default_model() {
    let tools = tools_list("p/m");
    let list = tools
      .get("tools")
      .and_then(Value::as_array)
      .into_iter()
      .flatten()
      .collect::<Vec<_>>();
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].get("name").and_then(Value::as_str), Some("run"));
    assert_eq!(
      list[0].get("description").and_then(Value::as_str),
      Some(RUN_DESCRIPTION)
    );
    assert!(
      list[0]
        .pointer("/inputSchema/properties/model/default")
        .is_none()
    );
    assert!(
      list[0]
        .pointer("/inputSchema/properties/read_only/default")
        .is_none()
    );
    assert!(
      list[0]
        .pointer("/inputSchema/properties/session_id")
        .is_some()
    );
    assert_eq!(
      list[1].get("name").and_then(Value::as_str),
      Some("list_models")
    );
    assert_eq!(
      list[1].get("description").and_then(Value::as_str),
      Some(LIST_MODELS_DESCRIPTION)
    );
    assert_eq!(
      list[2].get("name").and_then(Value::as_str),
      Some("list_sessions")
    );
    assert_eq!(
      list[2].get("description").and_then(Value::as_str),
      Some(LIST_SESSIONS_DESCRIPTION)
    );
  }

  #[test]
  fn negotiates_protocol_versions_and_rejects_malformed_initialize() {
    let supported = initialize_result(Some(&json!({
      "protocolVersion": "2025-06-18",
      "capabilities": {},
      "clientInfo": {"name": "t", "version": "1"},
    })))
    .unwrap_or_default();
    assert_eq!(
      supported.get("protocolVersion").and_then(Value::as_str),
      Some("2025-06-18")
    );
    assert_eq!(
      supported
        .pointer("/capabilities/tools/listChanged")
        .and_then(Value::as_bool),
      Some(true)
    );
    let unknown = initialize_result(Some(&json!({
      "protocolVersion": "1999-01-01",
      "capabilities": {},
      "clientInfo": {"name": "t", "version": "1"},
    })))
    .unwrap_or_default();
    assert_eq!(
      unknown.get("protocolVersion").and_then(Value::as_str),
      Some(LATEST_PROTOCOL_VERSION)
    );
    assert!(initialize_result(None).is_err());
  }

  #[test]
  fn validates_run_arguments() -> anyhow::Result<()> {
    let args = json!({"prompt": "task", "read_only": true, "model": "a/b", "thinking": "xhigh"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    let input = validate_run(arguments).map_err(anyhow::Error::msg)?;
    assert_eq!(input.prompt, "task");
    assert_eq!(input.read_only, Some(true));
    assert_eq!(input.model.as_deref(), Some("a/b"));
    assert_eq!(input.thinking.as_deref(), Some("xhigh"));

    let args = json!({"prompt": ""});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments).err().unwrap_or_default(),
      "Too small: expected string to have >=1 characters at prompt"
    );

    let args = json!({"prompt": "task", "model": "--flag"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments).err().unwrap_or_default(),
      "must be a model ID, not a flag at model"
    );

    let args = json!({"prompt": "task", "thinking": "huge"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments).err().unwrap_or_default(),
      "must be one of off, minimal, low, medium, high, xhigh, max at thinking"
    );
    Ok(())
  }

  #[test]
  fn lists_models_with_the_thinking_levels_each_supports() {
    let response = json!({"type": "response", "command": "get_available_models", "data": {"models": [
      {"provider": "p", "id": "plain", "reasoning": false, "contextWindow": 1000, "maxTokens": 10, "input": ["text"]},
      {"provider": "p", "id": "thinks", "reasoning": true, "contextWindow": 1000, "maxTokens": 10, "input": ["text", "image"]},
      {"provider": "p", "id": "mapped", "reasoning": true, "contextWindow": 1000, "maxTokens": 10, "input": ["text"],
        "thinkingLevelMap": {"off": null, "minimal": null, "low": "low", "max": "max"}},
    ]}});
    let stdout = format!("noise\n{{\"type\":\"other\"}}\n{response}\n");
    let models = available_models(stdout.as_bytes()).unwrap_or_default();
    assert_eq!(
      models_table(&models),
      [
        "model     context   max-out   images  thinking",
        "p/plain   1000      10        no      off",
        "p/thinks  1000      10        yes     off,minimal,low,medium,high",
        "p/mapped  1000      10        no      low,medium,high,max",
      ]
      .join("\n")
    );
    assert!(available_models(b"noise\n").is_none());
  }

  #[test]
  fn describes_progress_events() {
    assert_eq!(
      describe(&json!({"type": "agent_start"})),
      Some("started".to_owned())
    );
    assert_eq!(
      describe(
        &json!({"type": "tool_execution_start", "toolName": "bash", "args": {"command": "ls\n-l"}})
      ),
      Some("bash: ls -l".to_owned())
    );
    assert_eq!(
      describe(&json!({"type": "tool_execution_end", "toolName": "bash", "isError": true})),
      Some("bash failed".to_owned())
    );
    let message = json!({"type": "message_end", "message": {"role": "assistant", "stopReason": "toolUse", "content": [{"type": "text", "text": "a\n b"}]}});
    assert_eq!(describe(&message), Some("a b".to_owned()));
    assert_eq!(describe(&json!({"type": "other"})), None);
  }

  #[test]
  fn joins_text_blocks_and_truncates_progress() {
    let message = json!({"content": [{"type": "text", "text": "a"}, {"type": "image", "data": "x"}, {"type": "text", "text": "b"}]});
    assert_eq!(text_of(&message), "a\nb");
    let long = "x".repeat(201);
    let short = short_text(&long);
    assert_eq!(short.chars().count(), 200);
    assert!(short.ends_with("..."));
  }

  #[test]
  fn reports_run_failures() -> anyhow::Result<()> {
    let message =
      json!({"role": "assistant", "stopReason": "error", "errorMessage": "bad key", "content": []});
    let status = passing_status()?;
    let Err(RunFailure::Message(error)) = finish_run(status, Some(&message), "") else {
      anyhow::bail!("expected failure");
    };
    assert_eq!(error, "pi failed (error): bad key");
    let status = passing_status()?;
    let Err(RunFailure::Message(error)) = finish_run(status, None, "  stderr ") else {
      anyhow::bail!("expected failure");
    };
    assert!(error.starts_with("pi failed (exit "), "{error}");
    assert!(error.ends_with("): stderr"), "{error}");
    Ok(())
  }

  #[test]
  fn ends_the_conversation_when_the_prompt_is_rejected_or_handled() {
    let respond = |event: Value| {
      let (sender, _outbox) = mpsc::channel();
      let mut commands = Some(sender);
      let mut last = None;
      converse(&event, &mut commands, &mut false, &mut last);
      (commands.is_none(), last)
    };
    assert_eq!(
      respond(json!({"type": "response", "id": "prompt", "success": false, "error": "no key"})),
      (
        true,
        Some(json!({"stopReason": "error", "errorMessage": "no key"}))
      )
    );
    let handled = json!({"type": "response", "id": "prompt", "success": true, "data": {"disposition": "handled"}});
    assert_eq!(respond(handled), (true, None));
    let other = json!({"type": "response", "id": "other", "success": false});
    assert_eq!(respond(other), (false, None));
  }

  #[test]
  fn finds_pi_as_a_file_or_in_its_install_folder() -> anyhow::Result<()> {
    let name = format!("pi{}", std::env::consts::EXE_SUFFIX);
    let dir = tempfile::tempdir()?;
    let bin = dir.path().join("pi").join("bin");
    std::fs::create_dir_all(&bin)?;
    assert!(find_pi(dir.path()).is_err());
    std::fs::write(bin.join(&name), "")?;
    assert_eq!(find_pi(dir.path())?, bin.join(&name));

    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join(&name), "")?;
    assert_eq!(find_pi(dir.path())?, dir.path().join(&name));
    Ok(())
  }

  #[cfg(unix)]
  fn passing_status() -> anyhow::Result<ExitStatus> {
    Ok(Command::new("true").status()?)
  }

  #[cfg(windows)]
  fn passing_status() -> anyhow::Result<ExitStatus> {
    Ok(Command::new("cmd").args(["/C", "exit 0"]).status()?)
  }

  #[test]
  fn formats_the_log_clock() {
    assert_eq!(clock_hms(Duration::from_secs(0)), "00:00:00Z");
    assert_eq!(clock_hms(Duration::from_secs(3661)), "01:01:01Z");
  }

  #[test]
  fn turns_a_relative_run_dir_into_an_absolute_one() -> anyhow::Result<()> {
    let absolute = absolute_run_dir(Path::new("relative/run"))?;
    assert!(absolute.is_absolute(), "{}", absolute.display());
    assert!(absolute.ends_with("relative/run"), "{}", absolute.display());
    Ok(())
  }

  #[test]
  fn an_empty_cwd_is_the_default() {
    let default = resolve_cwd(None).ok();
    assert!(default.is_some());
    assert_eq!(resolve_cwd(Some(String::new())).ok(), default);
  }

  /// Writes an executable script. `install` does the writing: a process another test starts
  /// could inherit our open file, and running the script would fail with "text file busy".
  #[cfg(unix)]
  fn fake_pi(
    dir: &Path,
    script: &str,
  ) -> anyhow::Result<PathBuf> {
    let source = dir.join("fake-pi.sh");
    let pi = dir.join("fake-pi");
    std::fs::write(&source, format!("#!/bin/sh\n{script}"))?;
    let status = Command::new("install")
      .args(["-m", "755"])
      .args([&source, &pi])
      .status()?;
    anyhow::ensure!(status.success(), "install the fake pi: {status}");
    Ok(pi)
  }

  /// Runs a `run` tool call against a fake pi script in the run's `cwd`.
  #[cfg(unix)]
  fn with_fake_pi(
    script: &str,
    prompt: &str,
    talk: impl FnOnce(&mut dyn BufRead, io::PipeWriter) -> anyhow::Result<()>,
  ) -> anyhow::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let pi = fake_pi(dir.path(), script)?;
    let call = json!({
      "name": "run",
      "arguments": {"prompt": prompt, "cwd": dir.path(), "thinking": "low"},
      "_meta": {"progressToken": "t"},
    });
    with_server(pi, &dir.path().join("logs"), |reader, mut client_out| {
      rpc::write(&mut client_out, &rpc::request(1, "tools/call", &call))?;
      talk(reader, client_out)
    })?;
    Ok(dir)
  }

  #[cfg(unix)]
  fn receive(reader: &mut dyn BufRead) -> anyhow::Result<Value> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
  }

  #[cfg(unix)]
  #[test]
  fn runs_pi_and_returns_its_final_answer() -> anyhow::Result<()> {
    let script = r#"
echo "$@" > args
dir=
id=
while [ "$#" -gt 0 ]; do
  case "$1" in
    --session-dir) dir="$2"; shift 2 ;;
    --session-id) id="$2"; shift 2 ;;
    *) shift ;;
  esac
done
printf '{"type":"session","version":3,"id":"%s","cwd":"%s"}\n' "$id" "$PWD" > "$dir/2026-12-29T00-00-00-000Z_$id.jsonl"
printf '{"type":"message","message":{"role":"user","content":"hi"}}\n' >> "$dir/2026-12-29T00-00-00-000Z_$id.jsonl"
head -c 200000 /dev/zero >&2
IFS= read -r prompt
printf '%s' "$prompt" > prompt
printf '%s\n' '{"type":"agent_settled"}'
printf '%s\n' '{"id":"prompt","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}'
printf '%s\n' '{"type":"extension_ui_request","id":"d1","method":"confirm","title":"Sure?"}'
IFS= read -r answer
printf '%s' "$answer" > answer
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"working"}]}}'
printf '%s\n' '{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"done \ud83d"}]}}'
printf '%s\n' '{"type":"agent_settled"}'
cat > rest
"#;
    let prompt = "x".repeat(200_000);
    let mut args = String::new();
    let dir = with_fake_pi(script, &prompt, |reader, _client_out| {
      let progress = receive(reader)?;
      assert!(progress.to_string().contains("s] working\""), "{progress}");
      let response = receive(reader)?;
      let blocks = response
        .pointer("/result/content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
      assert_eq!(blocks.len(), 2);
      assert_eq!(
        blocks[0].get("text").and_then(Value::as_str),
        Some("done \u{fffd}")
      );
      let session = blocks[1]
        .get("text")
        .and_then(Value::as_str)
        .and_then(|text| text.strip_prefix("session_id: "))
        .unwrap_or_default()
        .to_owned();
      assert!(valid_session_id(&session), "{session}");
      Ok(())
    })?;
    args.push_str(&std::fs::read_to_string(dir.path().join("args"))?);
    let sent = |name: &str| -> anyhow::Result<Value> {
      Ok(serde_json::from_slice(&std::fs::read(
        dir.path().join(name),
      )?)?)
    };
    assert_eq!(
      sent("prompt")?,
      json!({"id": "prompt", "type": "prompt", "message": prompt})
    );
    assert_eq!(
      sent("answer")?,
      json!({"type": "extension_ui_response", "id": "d1", "cancelled": true})
    );
    assert_eq!(std::fs::read_to_string(dir.path().join("rest"))?, "");
    assert!(args.contains("--session-id "), "{args}");
    assert!(args.contains("--session-dir "), "{args}");
    assert!(args.contains("--model p/m --thinking low"), "{args}");
    assert!(!args.contains("--no-session"), "{args}");
    Ok(())
  }

  fn session_dir_with_jsonl(
    sessions: &Path,
    id: &str,
    cwd: &str,
    label: &str,
  ) -> anyhow::Result<PathBuf> {
    let dir = sessions.join(id);
    std::fs::create_dir_all(&dir)?;
    let meta = SessionMeta {
      cwd: cwd.to_owned(),
      model: "p/m".to_owned(),
      read_only: false,
      label: label.to_owned(),
    };
    std::fs::write(dir.join(META_FILE), serde_json::to_vec(&meta)?)?;
    let jsonl = dir.join(format!("2026-12-29T00-00-00-000Z_{id}.jsonl"));
    std::fs::write(
      &jsonl,
      format!(
        "{}\n{}\n",
        json!({"type": "session", "version": 3, "id": id, "cwd": cwd}),
        json!({"type": "message", "message": {"role": "user", "content": "hi"}})
      ),
    )?;
    Ok(dir)
  }

  #[test]
  fn validates_session_ids_and_rejects_traversal() {
    assert!(valid_session_id("a"));
    assert!(valid_session_id("a.b_c-1"));
    assert!(valid_session_id(&"a".repeat(128)));
    for bad in [
      "",
      "-a",
      "a-",
      ".a",
      "a/b",
      "a\\b",
      "../a",
      "a..b",
      "a b",
      &"a".repeat(129),
    ] {
      assert!(!valid_session_id(bad), "{bad}");
    }
  }

  #[test]
  fn builds_pi_arguments_for_new_and_read_only_sessions() {
    let meta = SessionMeta {
      cwd: "/tmp/p".to_owned(),
      model: "p/m".to_owned(),
      read_only: false,
      label: "x".to_owned(),
    };
    let dir = Path::new("/tmp/sessions/s1");
    assert_eq!(
      pi_args("s1", dir, &meta, None),
      vec![
        "--mode",
        "rpc",
        "--session-dir",
        "/tmp/sessions/s1",
        "--session-id",
        "s1",
        "--model",
        "p/m"
      ]
    );
    let read_only = SessionMeta {
      read_only: true,
      ..meta
    };
    assert_eq!(
      pi_args("s1", dir, &read_only, Some("high")),
      vec![
        "--mode",
        "rpc",
        "--session-dir",
        "/tmp/sessions/s1",
        "--session-id",
        "s1",
        "--model",
        "p/m",
        "--thinking",
        "high",
        "--tools",
        "read,grep,find,ls",
        "--no-mcp"
      ]
    );
  }

  #[test]
  fn rejects_unknown_empty_and_mismatched_sessions() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let cwd = root.path().join("project");
    std::fs::create_dir_all(&cwd)?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    let dir = session_dir_with_jsonl(&sessions, "s1", &cwd_text, "first")?;
    let meta = read_session_meta(&dir)?;
    let missing = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        session_id: Some("missing".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    );
    assert_eq!(missing.err().as_deref(), Some("session missing not found"));

    let empty_dir = sessions.join("empty");
    std::fs::create_dir_all(&empty_dir)?;
    std::fs::write(empty_dir.join(META_FILE), serde_json::to_vec(&meta)?)?;
    let empty = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        session_id: Some("empty".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    );
    assert_eq!(
      empty.err().as_deref(),
      Some("session empty has no saved pi conversation")
    );

    let wrong_model = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        model: Some("other".to_owned()),
        session_id: Some("s1".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    );
    assert_eq!(
      wrong_model.err().as_deref(),
      Some("model does not match session s1: stored p/m, given other")
    );
    let wrong_read_only = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        read_only: Some(true),
        session_id: Some("s1".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    );
    assert_eq!(
      wrong_read_only.err().as_deref(),
      Some("read_only does not match session s1: stored false, given true")
    );
    let wrong_cwd = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        cwd: Some("/".to_owned()),
        session_id: Some("s1".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    );
    let wrong_cwd = wrong_cwd.err().unwrap_or_default();
    assert!(
      wrong_cwd.starts_with("cwd does not match session s1"),
      "{wrong_cwd}"
    );
    let same = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        cwd: Some(cwd_text.clone()),
        read_only: Some(false),
        model: Some("p/m".to_owned()),
        session_id: Some("s1".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    )
    .map_err(anyhow::Error::msg)?;
    assert_eq!(same.id, "s1");
    assert_eq!(same.meta.model, "p/m");
    assert_eq!(same.meta.cwd, cwd_text);
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn rejects_an_empty_session_for_resume() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let dir = session_dir_with_jsonl(&sessions, "empty", "/tmp", "x")?;
    let jsonl = dir.join("2026-12-29T00-00-00-000Z_empty.jsonl");
    let content = std::fs::read_to_string(&jsonl)?;
    let header = content.lines().next().unwrap_or_default();
    std::fs::write(&jsonl, format!("{header}\n"))?;
    let input = RunInput {
      prompt: "x".to_owned(),
      session_id: Some("empty".to_owned()),
      ..RunInput::default()
    };
    let error = prepare_session(&input, &sessions, "default").err();
    assert_eq!(
      error.as_deref(),
      Some("session empty has no saved pi conversation")
    );
    Ok(())
  }

  #[test]
  fn locks_one_run_per_session_across_handles() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let dir_a = session_dir_with_jsonl(&sessions, "a", "/tmp", "a")?;
    session_dir_with_jsonl(&sessions, "b", "/tmp", "b")?;
    let meta = read_session_meta(&dir_a)?;
    let input_a = RunInput {
      prompt: "x".to_owned(),
      session_id: Some("a".to_owned()),
      ..RunInput::default()
    };
    let first = prepare_session(&input_a, &sessions, "default").map_err(anyhow::Error::msg)?;
    assert_eq!(first.id, "a");
    let second = prepare_session(&input_a, &sessions, "default");
    assert_eq!(second.err().as_deref(), Some("session a is busy"));
    let input_b = RunInput {
      session_id: Some("b".to_owned()),
      ..input_a
    };
    let other = prepare_session(&input_b, &sessions, "default").map_err(anyhow::Error::msg)?;
    assert_eq!(other.id, "b");
    assert_eq!(meta.cwd, first.meta.cwd);
    Ok(())
  }

  #[test]
  fn lists_sessions_newest_first_and_skips_corrupt_entries() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let old = session_dir_with_jsonl(&sessions, "old", "/tmp", "old")?
      .join("2026-12-29T00-00-00-000Z_old.jsonl");
    let new = session_dir_with_jsonl(&sessions, "new", "/tmp", "new")?
      .join("2026-12-29T00-00-00-000Z_new.jsonl");
    let old_time = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(1_000));
    let new_time = SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(2_000));
    let (Some(old_time), Some(new_time)) = (old_time, new_time) else {
      anyhow::bail!("missing times");
    };
    std::fs::File::options()
      .write(true)
      .open(&old)?
      .set_modified(old_time)?;
    std::fs::File::options()
      .write(true)
      .open(&new)?
      .set_modified(new_time)?;
    let corrupt = sessions.join("corrupt");
    std::fs::create_dir_all(&corrupt)?;
    std::fs::write(corrupt.join(META_FILE), "{bad")?;
    let result = list_sessions_worker(&sessions);
    let text = result
      .pointer("/content/0/text")
      .and_then(Value::as_str)
      .unwrap_or_default();
    let list: Value = serde_json::from_str(text)?;
    let ids = list
      .as_array()
      .into_iter()
      .flatten()
      .filter_map(|item| item.get("session_id").and_then(Value::as_str))
      .collect::<Vec<_>>();
    assert_eq!(ids, vec!["new", "old"]);
    Ok(())
  }

  /// Runs the MCP server over pipes with the given `pi` executable and run dir.
  #[cfg(unix)]
  fn with_server(
    pi: PathBuf,
    run_dir: &Path,
    talk: impl FnOnce(&mut dyn BufRead, io::PipeWriter) -> anyhow::Result<()>,
  ) -> anyhow::Result<()> {
    let mut server = Server {
      model: "p/m".to_owned(),
      sessions_dir: run_dir.join("sessions"),
      log_dir: run_dir.to_owned(),
      pi,
    };
    let (server_in, client_out) = io::pipe()?;
    let (client_in, mut server_out) = io::pipe()?;
    let handle = thread::spawn(move || run_server(&mut server, server_in, &mut server_out));
    let mut reader = BufReader::new(client_in);
    talk(&mut reader, client_out)?;
    match handle.join() {
      Ok(result) => result,
      Err(_) => anyhow::bail!("server thread failed"),
    }
  }

  #[cfg(unix)]
  #[test]
  fn locks_a_new_session_until_its_run_ends() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let cwd = root.path().join("project");
    std::fs::create_dir_all(&cwd)?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    let created = prepare_session(
      &RunInput {
        prompt: "first".to_owned(),
        cwd: Some(cwd_text.clone()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    )
    .map_err(anyhow::Error::msg)?;
    let id = created.id.clone();
    std::fs::write(
      created
        .dir
        .join(format!("2026-12-29T00-00-00-000Z_{id}.jsonl")),
      format!(
        "{}\n{}\n",
        json!({"type": "session", "version": 3, "id": id, "cwd": cwd_text}),
        json!({"type": "message", "message": {"role": "user", "content": "hi"}})
      ),
    )?;
    let resume = RunInput {
      prompt: "second".to_owned(),
      session_id: Some(id.clone()),
      ..RunInput::default()
    };
    {
      let busy = prepare_session(&resume, &sessions, "default");
      assert_eq!(
        busy.err().as_deref(),
        Some(format!("session {id} is busy").as_str())
      );
    }
    drop(created);
    let busy = format!("session {id} is busy");
    let mut last = None;
    // A process another test is starting can briefly inherit the lock file and keep it locked
    for _ in 0..100 {
      match prepare_session(&resume, &sessions, "default") {
        Ok(resumed) => {
          assert_eq!(resumed.id, id);
          assert!(!resumed.created);
          return Ok(());
        }
        Err(error) if error == busy => {
          last = Some(error);
          thread::sleep(Duration::from_millis(10));
        }
        Err(error) => anyhow::bail!("{error}"),
      }
    }
    anyhow::bail!("lock did not release: {last:?}")
  }

  #[cfg(unix)]
  #[test]
  fn a_failed_new_run_removes_its_folder_and_a_failed_resume_keeps_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let run_dir = dir.path().join("run");
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project)?;
    let cwd = project.to_string_lossy().into_owned();
    let script = r#"
id=
while [ "$#" -gt 0 ]; do
  if [ "$1" = --session-id ]; then id="$2"; shift 2; else shift; fi
done
printf "Warning: No project session found with id '%s'; creating a new session with that id.\n" "$id" >&2
printf 'real error\n' >&2
exit 1
"#;
    let pi = fake_pi(&project, script)?;
    with_server(pi, &run_dir, |reader, mut client_out| {
      let call = json!({
        "name": "run",
        "arguments": {"prompt": "task", "cwd": cwd},
      });
      rpc::write(&mut client_out, &rpc::request(1, "tools/call", &call))?;
      let response = receive(reader)?;
      let text = response
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or_default();
      assert_eq!(
        response.pointer("/result/isError").and_then(Value::as_bool),
        Some(true)
      );
      assert!(!text.contains("No project session found"), "{text}");
      assert!(text.contains("real error"), "{text}");
      let sessions = run_dir.join("sessions");
      let count = std::fs::read_dir(&sessions)?.count();
      assert_eq!(count, 0);
      Ok(())
    })?;
    let sessions = run_dir.join("sessions");
    let existing = session_dir_with_jsonl(&sessions, "existing", &cwd, "x")?;
    let resume_script = "printf '%s\\n' \"Warning: No project session found with id 'existing'; creating a new session with that id.\" >&2\nexit 1\n";
    let pi = fake_pi(&project, resume_script)?;
    with_server(pi, &run_dir, |reader, mut client_out| {
      let call = json!({
        "name": "run",
        "arguments": {"prompt": "task", "session_id": "existing"},
      });
      rpc::write(&mut client_out, &rpc::request(1, "tools/call", &call))?;
      let response = receive(reader)?;
      let text = response
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or_default();
      assert!(text.contains("No project session found"), "{text}");
      assert!(text.contains("\nsession_id: existing"), "{text}");
      assert!(existing.exists());
      Ok(())
    })?;
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn cancel_and_disconnect_let_pi_clean_up_without_a_reply() -> anyhow::Result<()> {
    let script = r#"
trap 'echo > stopped; exit 143' TERM
echo '{"type":"agent_start"}'
while :; do sleep 0.05; done
"#;
    for cancel in [true, false] {
      let dir = with_fake_pi(script, "task", |reader, mut client_out| {
        let progress = receive(reader)?;
        assert!(progress.to_string().contains("s] started\""), "{progress}");
        if cancel {
          let params = json!({"requestId": 1});
          rpc::write(
            &mut client_out,
            &rpc::notification("notifications/cancelled", &params),
          )?;
          rpc::write(&mut client_out, &rpc::request(2, "ping", &json!({})))?;
          assert_eq!(receive(reader)?, rpc::response(&json!(2), &json!({})));
        }
        drop(client_out);
        let mut rest = String::new();
        reader.read_to_string(&mut rest)?;
        assert_eq!(rest, "");
        Ok(())
      })?;
      assert!(dir.path().join("stopped").exists(), "cancel: {cancel}");
    }
    Ok(())
  }
}
