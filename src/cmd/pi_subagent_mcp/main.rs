//! `pi_subagent_mcp` is an MCP server over stdio that exposes two tools for delegating
//! work to `pi`: `run` and `list_models`.
//!
//! `run` starts `pi --mode json --no-session --model <model>` in the requested folder,
//! sends the prompt on stdin, streams progress as MCP progress notifications, and returns
//! pi's final assistant text. `read_only` restricts pi to `read,grep,find,ls` and disables
//! MCP. `list_models` runs `pi --list-models` and prints the result with the default model.
//!
//! `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`). `PI_RUN_DIR`
//! sets where `run` writes its logs (default `~/.cache/pi-run`).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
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
const HEARTBEAT: Duration = Duration::from_secs(10);
const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const STDERR_MAX_BYTES: usize = 32_768;
const STDERR_MAX_CHARS: usize = 4_000;
const SHORT_MAX_CHARS: usize = 200;

const RUN_DESCRIPTION: &str = "Delegate a task to the pi coding agent and return its final answer. pi cannot see this conversation: include file paths, constraints and the expected output in the prompt.";
const LIST_MODELS_DESCRIPTION: &str = "List the models pi can use. Pass one to run's model parameter as provider/model, joining the first two columns with a slash.";

const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const INTERNAL_ERROR: i64 = -32603;

#[derive(Debug, clap::Parser)]
pub struct PiSubagentMcpCommand {}

pub fn main(_args: &PiSubagentMcpCommand) -> anyhow::Result<()> {
  let model = match std::env::var_os("PI_MODEL") {
    Some(model) => model.to_string_lossy().into_owned(),
    None => DEFAULT_MODEL.to_owned(),
  };
  let log_dir = match std::env::var_os("PI_RUN_DIR") {
    Some(dir) => PathBuf::from(dir),
    None => std::env::home_dir()
      .context("find the home folder")?
      .join(".cache")
      .join("pi-run"),
  };
  run_server(&model, &log_dir)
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

struct RunInput {
  prompt: String,
  cwd: Option<String>,
  read_only: bool,
  model: String,
}

struct RunRequest {
  input: RunInput,
  log: PathBuf,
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
}

fn run_server(
  model: &str,
  log_dir: &Path,
) -> anyhow::Result<()> {
  let (events_tx, events_rx) = mpsc::channel::<MainEvent>();
  let reader_tx = events_tx.clone();
  let reader = thread::spawn(move || read_client(&reader_tx));
  let stdout = io::stdout();
  let mut out = stdout.lock();
  let mut server = Server {
    model: model.to_owned(),
    log_dir: log_dir.to_path_buf(),
  };
  let mut pending: HashMap<String, Pending> = HashMap::new();
  let mut workers: Vec<JoinHandle<()>> = Vec::new();
  let mut stdin_open = true;
  let mut read_error: Option<String> = None;
  let mut result = Ok(());
  while stdin_open || !pending.is_empty() {
    let event = match events_rx.recv() {
      Ok(event) => event,
      Err(error) => {
        result = Err(error).context("receive server events");
        break;
      }
    };
    let step = match event {
      MainEvent::Message(message) => {
        server.handle_message(&message, &mut out, &mut pending, &mut workers, &events_tx)
      }
      MainEvent::Eof => {
        stdin_open = false;
        Ok(())
      }
      MainEvent::ReadError(error) => {
        stdin_open = false;
        read_error = Some(error);
        Ok(())
      }
      MainEvent::Progress { key, message } => send_progress(&key, &message, &mut pending, &mut out),
      MainEvent::Done { key, result } => {
        if let Some(request) = pending.remove(&key) {
          write_message(
            &mut out,
            &json!({"jsonrpc": "2.0", "id": request.id, "result": result}),
          )
          .context("send the tool result")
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
            Ok(result) => write_message(out, &response(&id, &result))?,
            Err(error) => write_message(out, &error_response(&id, INTERNAL_ERROR, &error))?,
          }
        }
      }
      "ping" => {
        if let Some(id) = id {
          write_message(out, &response(&id, &json!({})))?;
        }
      }
      "tools/list" => {
        if let Some(id) = id {
          write_message(out, &response(&id, &tools_list(&self.model)))?;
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
          write_message(
            out,
            &error_response(&id, METHOD_NOT_FOUND, "Method not found"),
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
      write_message(
        out,
        &error_response(id, INTERNAL_ERROR, "Invalid tools/call request"),
      )?;
      return Ok(None);
    };
    let Some(name) = params.get("name").and_then(Value::as_str) else {
      write_message(
        out,
        &error_response(id, INTERNAL_ERROR, "Invalid tools/call request"),
      )?;
      return Ok(None);
    };
    let empty = Map::new();
    let arguments = match params.get("arguments") {
      None => &empty,
      Some(Value::Object(arguments)) => arguments,
      Some(_) => {
        write_message(
          out,
          &error_response(id, INTERNAL_ERROR, "Invalid tools/call request"),
        )?;
        return Ok(None);
      }
    };
    let call = match name {
      "run" => match validate_run(arguments, &self.model) {
        Ok(input) => ToolCall::Run(input),
        Err(error) => {
          let text = format!(
            "MCP error {INVALID_PARAMS}: Input validation error: Invalid arguments for tool run: {error}"
          );
          write_message(out, &response(id, &tool_error(&text)))?;
          return Ok(None);
        }
      },
      "list_models" => ToolCall::ListModels,
      other => {
        let text = format!("MCP error {INVALID_PARAMS}: Tool {other} not found");
        write_message(out, &response(id, &tool_error(&text)))?;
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
          thread::spawn(move || {
            let request = RunRequest {
              input,
              log,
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
            write_message(
              out,
              &response(&request.id, &tool_error(&format!("{error:#}"))),
            )?;
          }
          return Ok(());
        }
      },
      ToolCall::ListModels => {
        let model = self.model.clone();
        thread::spawn(move || {
          let result = list_models_worker(&cancel_rx, &model);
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

fn read_client(events: &Sender<MainEvent>) {
  let mut reader = BufReader::new(io::stdin());
  let mut buf = Vec::new();
  loop {
    match read_line(&mut reader, &mut buf) {
      Ok(Some(line)) => {
        if line.is_empty() {
          continue;
        }
        match serde_json::from_slice::<Value>(line) {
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

fn read_line<'a>(
  reader: &mut impl BufRead,
  buf: &'a mut Vec<u8>,
) -> io::Result<Option<&'a [u8]>> {
  buf.clear();
  if reader.read_until(b'\n', buf)? == 0 {
    return Ok(None);
  }
  let Some(line) = buf.strip_suffix(b"\n") else {
    return Ok(None);
  };
  Ok(Some(line.strip_suffix(b"\r").unwrap_or(line)))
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
  write_message(
    out,
    &json!({
      "jsonrpc": "2.0",
      "method": "notifications/progress",
      "params": {
        "progressToken": token,
        "progress": progress,
        "message": text,
      },
    }),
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
            "cwd": {
              "description": "Absolute working directory; defaults to the project",
              "type": "string",
            },
            "read_only": {
              "default": false,
              "description": "Only let pi read and search files",
              "type": "boolean",
            },
            "model": {
              "default": model,
              "description": "pi model, as provider/id; omit unless a specific model is wanted (see list_models)",
              "type": "string",
              "pattern": "^[^-\\s]\\S*$",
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
    ],
  })
}

fn validate_run(
  arguments: &Map<String, Value>,
  default_model: &str,
) -> Result<RunInput, String> {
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
    None => false,
    Some(Value::Bool(read_only)) => *read_only,
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected boolean, received {} at read_only",
        json_type(value)
      ));
      false
    }
  };
  let model = match arguments.get("model") {
    None => default_model.to_owned(),
    Some(Value::String(model)) if valid_model(model) => model.clone(),
    Some(Value::String(_)) => {
      errors.push("must be a model ID, not a flag at model".to_owned());
      default_model.to_owned()
    }
    Some(value) => {
      errors.push(format!(
        "Invalid input: expected string, received {} at model",
        json_type(value)
      ));
      default_model.to_owned()
    }
  };
  if !errors.is_empty() {
    return Err(errors.join("\n"));
  }
  let prompt = prompt.ok_or_else(|| "Invalid arguments for tool run".to_owned())?;
  Ok(RunInput {
    prompt,
    cwd,
    read_only,
    model,
  })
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
  let RunRequest {
    input,
    log,
    progress_enabled,
  } = request;
  let action = execute_run(rx, stdout_tx, events, key, input, &log, progress_enabled);
  match action {
    Ok(text) => {
      if let Err(error) = append_log(&log, &format!("=== RESULT ===\n{text}")) {
        return tool_error(&format!("{error:#}"));
      }
      let text = if text.is_empty() {
        "(pi returned an empty answer)"
      } else {
        text.as_str()
      };
      tool_text(text)
    }
    Err(RunFailure::Aborted) => {
      if let Err(error) = append_log(&log, "The operation was aborted") {
        eprintln!("pi_subagent_mcp: log an aborted run: {error:#}");
      }
      tool_error(&format!(
        "The operation was aborted\nLog: {}",
        log.display()
      ))
    }
    Err(RunFailure::Message(message)) => {
      if let Err(error) = append_log(&log, &message) {
        return tool_error(&format!("{error:#}"));
      }
      tool_error(&format!("{message}\nLog: {}", log.display()))
    }
  }
}

fn execute_run(
  rx: &Receiver<WorkerInput>,
  stdout_tx: Sender<WorkerInput>,
  events: &Sender<MainEvent>,
  key: &str,
  input: RunInput,
  log: &Path,
  progress_enabled: bool,
) -> Result<String, RunFailure> {
  let RunInput {
    prompt,
    cwd,
    read_only,
    model,
  } = input;
  let cwd = resolve_cwd(cwd)?;
  let mut child = spawn_pi(&prompt, &cwd, read_only, &model)?;
  let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
    stop_child(&mut child, None);
    return Err(RunFailure::Message(
      "pi started without piped stdio".to_owned(),
    ));
  };
  let stdout_handle = spawn_stdout_reader(stdout, stdout_tx);
  let stderr_handle = thread::spawn(move || read_stderr_tail(stderr));
  let started = Instant::now();
  let mut last = None;
  let mut session = Drive {
    child: &mut child,
    rx,
    events,
    key,
    log,
    progress_enabled,
    started,
  };
  let outcome = drive_pi(&mut session, &mut last);
  let stdout_error = match stdout_handle.join() {
    Ok(Ok(())) => None,
    Ok(Err(error)) => Some(format!("read pi stdout: {error}")),
    Err(_) => Some("pi stdout reader failed".to_owned()),
  };
  let stderr_bytes = match stderr_handle.join() {
    Ok(Ok(bytes)) => bytes,
    Ok(Err(error)) => {
      eprintln!("pi_subagent_mcp: read pi stderr: {error}");
      Vec::new()
    }
    Err(_) => {
      eprintln!("pi_subagent_mcp: pi stderr reader failed");
      Vec::new()
    }
  };
  let stderr_text = String::from_utf8_lossy(&stderr_bytes);
  let stderr = limit_tail(&stderr_text, STDERR_MAX_CHARS);
  match outcome {
    LoopEnd::Canceled => {
      if let Some(error) = stdout_error {
        eprintln!("pi_subagent_mcp: {error}");
      }
      Err(RunFailure::Aborted)
    }
    LoopEnd::Failed(message) => {
      if let Some(error) = stdout_error {
        eprintln!("pi_subagent_mcp: {error}");
      }
      Err(RunFailure::Message(message))
    }
    LoopEnd::Exited(status) => {
      if let Some(error) = stdout_error {
        return Err(RunFailure::Message(error));
      }
      finish_run(status, last.as_ref(), &stderr)
    }
  }
}

fn resolve_cwd(cwd: Option<String>) -> Result<PathBuf, RunFailure> {
  if let Some(cwd) = cwd {
    return Ok(PathBuf::from(cwd));
  }
  if let Some(dir) = std::env::var_os("CLAUDE_PROJECT_DIR") {
    return Ok(PathBuf::from(dir));
  }
  std::env::current_dir()
    .map_err(|error| RunFailure::Message(format!("get current directory: {error}")))
}

fn spawn_pi(
  prompt: &str,
  cwd: &Path,
  read_only: bool,
  model: &str,
) -> Result<Child, RunFailure> {
  let mut command = Command::new("pi");
  command.args(["--mode", "json", "--no-session", "--model", model]);
  if read_only {
    command.args(["--tools", "read,grep,find,ls", "--no-mcp"]);
  }
  command
    .current_dir(cwd)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  let mut child = command
    .spawn()
    .map_err(|error| RunFailure::Message(spawn_error("pi", &error)))?;
  let Some(mut stdin) = child.stdin.take() else {
    stop_child(&mut child, None);
    return Err(RunFailure::Message(
      "pi started without piped stdin".to_owned(),
    ));
  };
  match stdin.write_all(prompt.as_bytes()) {
    Ok(()) => {}
    Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
    Err(error) => {
      drop(stdin);
      stop_child(&mut child, None);
      return Err(RunFailure::Message(format!("write prompt to pi: {error}")));
    }
  }
  Ok(child)
}

fn spawn_stdout_reader(
  stdout: impl Read + Send + 'static,
  stdout_tx: Sender<WorkerInput>,
) -> JoinHandle<io::Result<()>> {
  thread::spawn(move || -> io::Result<()> {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    let result = loop {
      match read_line(&mut reader, &mut buf) {
        Ok(Some(line)) => {
          if line.is_empty() {
            continue;
          }
          let Ok(event) = serde_json::from_slice::<Value>(line) else {
            continue;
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
  rx: &'a Receiver<WorkerInput>,
  events: &'a Sender<MainEvent>,
  key: &'a str,
  log: &'a Path,
  progress_enabled: bool,
  started: Instant,
}

fn drive_pi(
  drive: &mut Drive,
  last: &mut Option<Value>,
) -> LoopEnd {
  let Drive {
    child,
    rx,
    events,
    key,
    log,
    progress_enabled,
    started,
  } = drive;
  let mut deadline = if *progress_enabled {
    started.checked_add(HEARTBEAT)
  } else {
    None
  };
  let mut current = "starting".to_owned();
  let mut status = None;
  let mut stdout_closed = false;
  loop {
    if *progress_enabled && deadline.is_some_and(|at| Instant::now() >= at) {
      if events
        .send(MainEvent::Progress {
          key: (*key).to_owned(),
          message: current.clone(),
        })
        .is_err()
      {
        stop_child(child, status);
        return LoopEnd::Canceled;
      }
      deadline = deadline.and_then(|at| at.checked_add(HEARTBEAT));
    }
    if status.is_none() {
      match child.try_wait() {
        Ok(Some(exit)) => status = Some(exit),
        Ok(None) => {}
        Err(error) => {
          stop_child(child, None);
          return LoopEnd::Failed(format!("wait for pi: {error}"));
        }
      }
    }
    if stdout_closed && let Some(exit) = status {
      return LoopEnd::Exited(exit);
    }
    let timeout = loop_timeout(*progress_enabled, deadline, stdout_closed);
    let input = match timeout {
      Some(timeout) => match rx.recv_timeout(timeout) {
        Ok(input) => Some(input),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => {
          stop_child(child, status);
          return LoopEnd::Canceled;
        }
      },
      None => {
        if let Ok(input) = rx.recv() {
          Some(input)
        } else {
          stop_child(child, status);
          return LoopEnd::Canceled;
        }
      }
    };
    let Some(input) = input else {
      continue;
    };
    match input {
      WorkerInput::Event(event) => {
        if let Some(message) = note_event(&event, last) {
          if let Err(error) = append_log(log, &message) {
            stop_child(child, status);
            return LoopEnd::Failed(format!("{error:#}"));
          }
          current = message;
          if events
            .send(MainEvent::Progress {
              key: (*key).to_owned(),
              message: current.clone(),
            })
            .is_err()
          {
            stop_child(child, status);
            return LoopEnd::Canceled;
          }
        }
      }
      WorkerInput::StdoutEof => stdout_closed = true,
      WorkerInput::Cancel => {
        stop_child(child, status);
        return LoopEnd::Canceled;
      }
    }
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
  model: &str,
) -> Value {
  let mut command = Command::new("pi");
  command
    .arg("--list-models")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  let mut child = match command.spawn() {
    Ok(child) => child,
    Err(error) => {
      return tool_error(&format!(
        "pi --list-models failed: {}",
        spawn_error("pi", &error)
      ));
    }
  };
  let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
    stop_child(&mut child, None);
    return tool_error("pi --list-models failed: pi started without piped stdio");
  };
  let stdout_handle = thread::spawn(move || read_all(stdout));
  let stderr_handle = thread::spawn(move || read_all(stderr));
  let started = Instant::now();
  let deadline = started.checked_add(LIST_MODELS_TIMEOUT);
  let mut status = None;
  let mut canceled = false;
  let mut timed_out = false;
  loop {
    match child.try_wait() {
      Ok(Some(exit)) => {
        status = Some(exit);
        break;
      }
      Ok(None) => {}
      Err(error) => {
        stop_child(&mut child, None);
        drop(collect_output(stdout_handle));
        drop(collect_output(stderr_handle));
        return tool_error(&format!("pi --list-models failed: wait for pi: {error}"));
      }
    }
    let now = Instant::now();
    if deadline.is_some_and(|at| now >= at) {
      timed_out = true;
      break;
    }
    let wait = deadline.map_or(POLL, |at| at.saturating_duration_since(now).min(POLL));
    match rx.recv_timeout(wait) {
      Ok(WorkerInput::Cancel) | Err(RecvTimeoutError::Disconnected) => {
        canceled = true;
        break;
      }
      Ok(WorkerInput::Event(_) | WorkerInput::StdoutEof) | Err(RecvTimeoutError::Timeout) => {}
    }
  }
  if canceled || timed_out {
    stop_child(&mut child, status);
  }
  let stdout_bytes = collect_output(stdout_handle);
  let stderr_bytes = collect_output(stderr_handle);
  if canceled {
    return tool_error("pi --list-models failed: The operation was aborted");
  }
  let stdout = String::from_utf8_lossy(&stdout_bytes);
  let stderr = String::from_utf8_lossy(&stderr_bytes);
  let stderr_trim = stderr.trim();
  let success = status.is_some_and(|status| status.success());
  if timed_out || !success {
    let message = if stderr_trim.is_empty() {
      "pi --list-models failed: Command failed: pi --list-models\n".to_owned()
    } else {
      format!("pi --list-models failed: {stderr_trim}")
    };
    return tool_error(&message);
  }
  let stdout_trim = stdout.trim();
  let models = if !stdout_trim.is_empty() {
    stdout_trim
  } else if !stderr_trim.is_empty() {
    stderr_trim
  } else {
    "(pi listed no models)"
  };
  tool_text(&format!("Default: {model}\n\n{models}"))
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

fn stop_child(
  child: &mut Child,
  known: Option<ExitStatus>,
) -> Option<ExitStatus> {
  if known.is_some() {
    return known;
  }
  match child.try_wait() {
    Ok(Some(status)) => return Some(status),
    Ok(None) => {}
    Err(error) => eprintln!("pi_subagent_mcp: check pi: {error}"),
  }
  if let Err(error) = child.kill() {
    eprintln!("pi_subagent_mcp: kill pi: {error}");
  }
  match child.wait() {
    Ok(status) => Some(status),
    Err(error) => {
      eprintln!("pi_subagent_mcp: wait for pi: {error}");
      None
    }
  }
}

fn spawn_error(
  program: &str,
  error: &io::Error,
) -> String {
  match error.kind() {
    io::ErrorKind::NotFound => format!("spawn {program} ENOENT"),
    io::ErrorKind::PermissionDenied => format!("spawn {program} EACCES"),
    _ => format!("spawn {program} {error}"),
  }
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
  format!("{hours:02}:{minutes:02}:{seconds:02}")
}

fn write_message(
  out: &mut impl Write,
  message: &Value,
) -> anyhow::Result<()> {
  serde_json::to_writer(&mut *out, message).context("encode a message")?;
  out.write_all(b"\n").context("write a message delimiter")?;
  out.flush().context("flush messages")
}

fn response(
  id: &Value,
  result: &Value,
) -> Value {
  json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn error_response(
  id: &Value,
  code: i64,
  message: &str,
) -> Value {
  json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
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
  fn lists_the_two_tools_with_the_default_model() {
    let tools = tools_list("p/m");
    let list = tools
      .get("tools")
      .and_then(Value::as_array)
      .into_iter()
      .flatten()
      .collect::<Vec<_>>();
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].get("name").and_then(Value::as_str), Some("run"));
    assert_eq!(
      list[0].get("description").and_then(Value::as_str),
      Some(RUN_DESCRIPTION)
    );
    assert_eq!(
      list[0]
        .pointer("/inputSchema/properties/model/default")
        .and_then(Value::as_str),
      Some("p/m")
    );
    assert_eq!(
      list[1].get("name").and_then(Value::as_str),
      Some("list_models")
    );
    assert_eq!(
      list[1].get("description").and_then(Value::as_str),
      Some(LIST_MODELS_DESCRIPTION)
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
    let args = json!({"prompt": "task", "read_only": true, "model": "a/b"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    let input = validate_run(arguments, "default").map_err(anyhow::Error::msg)?;
    assert_eq!(input.prompt, "task");
    assert!(input.read_only);
    assert_eq!(input.model, "a/b");

    let args = json!({"prompt": ""});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments, "default").err().unwrap_or_default(),
      "Too small: expected string to have >=1 characters at prompt"
    );

    let args = json!({"prompt": "task", "model": "--flag"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments, "default").err().unwrap_or_default(),
      "must be a model ID, not a flag at model"
    );
    Ok(())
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
    assert_eq!(clock_hms(Duration::from_secs(0)), "00:00:00");
    assert_eq!(clock_hms(Duration::from_secs(3661)), "01:01:01");
  }
}
