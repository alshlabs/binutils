use std::collections::HashMap;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::mpsc::Receiver;
use std::sync::mpsc::Sender;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context;
use platform_rpc as rpc;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::log::DeltaKind;
use crate::log::LogFile;
use crate::log::log_path;
use crate::log::remove_old_logs;
use crate::session::valid_session_id;
use crate::text::short_text;
use crate::text::tool_error;
use crate::tools::Descriptions;
use crate::tools::tools_list;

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

/// An agent that the MCP server delegates to, with the tools `run`, `list_models`,
/// `list_sessions` and optionally `compact`. Each call but `list_sessions` has a thread of its own.
pub trait Subagent: Clone + Send + 'static {
  /// The name the server gives to clients.
  const NAME: &'static str;
  /// The values `run` accepts as `thinking`; any when empty.
  const THINKING_LEVELS: &'static [&'static str];

  fn descriptions(&self) -> Descriptions;
  fn run(
    &self,
    call: &mut Call,
    input: RunInput,
  ) -> RunExecution;
  fn list_models(
    &self,
    call: &mut Call,
  ) -> Value;
  fn list_sessions(&self) -> Value;
  /// Only called if `descriptions` has a `compact`.
  fn compact(
    &self,
    _call: &mut Call,
    _input: CompactInput,
  ) -> RunExecution {
    RunExecution {
      result: Err(RunFailure::Message(format!(
        "{} can't compact sessions",
        Self::NAME
      ))),
      session_id: None,
      context: None,
    }
  }
}

/// A tool call in progress.
pub struct Call {
  /// Messages from the agent, and the client's cancellation.
  pub inputs: Receiver<WorkerInput>,
  pub(crate) sender: Sender<WorkerInput>,
  client: String,
  /// The id Claude Code gave the call, which it also shows its own clients.
  tool_use_id: Option<String>,
  /// Set while a run is logged.
  log: Option<LogFile>,
  log_path: Option<PathBuf>,
  key: String,
  /// Set when the client wants progress notifications.
  events: Option<Sender<MainEvent>>,
}

impl Call {
  /// Logs a run in the folder of its session, from its start and `settings` to how it ended. The
  /// session must stay locked until this returns: the log has one writer, and a reader takes the
  /// end of the lock for the end of the log.
  pub fn log_run(
    &mut self,
    session_dir: &Path,
    settings: &str,
    run: impl FnOnce(&mut Call) -> Result<String, RunFailure>,
  ) -> Result<String, RunFailure> {
    let path = log_path(session_dir);
    self.log = Some(LogFile::open(path.clone()).map_err(|error| failure(&error))?);
    self.log_path = Some(path);
    let mut started = format!("started by {} (pid {})", self.client, std::process::id());
    if let Some(call) = &self.tool_use_id {
      started.push_str(" for ");
      started.push_str(call);
    }
    self
      .log_entry(&started)
      .and_then(|()| self.log_entry(settings))
      .map_err(|error| failure(&error))?;
    let result = run(self);
    let logged = match &result {
      Ok(_) => self.log_entry("done"),
      Err(RunFailure::Aborted) => self.log_entry("aborted"),
      Err(RunFailure::Message(message)) => self.log_entry(&format!("failed: {message}")),
    };
    self.log = None;
    match logged {
      Err(error) if result.is_ok() => Err(failure(&error)),
      Err(error) => {
        eprintln!("subagent-mcp: log the end of a run: {error:#}");
        result
      }
      Ok(()) => result,
    }
  }

  /// Adds an entry to the log of the run, if it has one.
  pub fn log_entry(
    &mut self,
    message: &str,
  ) -> anyhow::Result<()> {
    self.log.as_mut().map_or(Ok(()), |log| log.entry(message))
  }

  pub(crate) fn log_delta(
    &mut self,
    kind: DeltaKind,
    text: &str,
    new_message: bool,
  ) -> anyhow::Result<()> {
    self
      .log
      .as_mut()
      .map_or(Ok(()), |log| log.delta(kind, text, new_message))
  }

  /// Sends a progress notification if the client wants them; false when the server is gone.
  pub(crate) fn progress(
    &self,
    message: &str,
  ) -> bool {
    self.events.as_ref().is_none_or(|events| {
      let progress = MainEvent::Progress {
        key: self.key.clone(),
        message: message.to_owned(),
      };
      events.send(progress).is_ok()
    })
  }

  /// When to repeat the last progress message.
  pub(crate) fn heartbeat(&self) -> Option<Instant> {
    self.events.as_ref()?;
    Instant::now().checked_add(HEARTBEAT)
  }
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

pub enum WorkerInput {
  Event(Value),
  StdoutEof,
  Cancel,
}

#[derive(Default)]
pub struct RunInput {
  pub prompt: String,
  pub cwd: Option<String>,
  pub read_only: Option<bool>,
  pub model: Option<String>,
  pub thinking: Option<String>,
  pub session_id: Option<String>,
}

pub struct CompactInput {
  pub session_id: String,
  pub instructions: Option<String>,
}

pub struct RunExecution {
  pub result: Result<String, RunFailure>,
  /// The session, if it can be continued.
  pub session_id: Option<String>,
  /// The size of the session's context, if the agent told it.
  pub context: Option<String>,
}

enum ToolCall {
  Run(RunInput),
  Compact(CompactInput),
  ListModels,
}

pub enum RunFailure {
  Aborted,
  Message(String),
}

fn failure(error: &anyhow::Error) -> RunFailure {
  RunFailure::Message(format!("{error:#}"))
}

struct Server<'a, S> {
  subagent: &'a S,
  client: String,
}

/// Serves MCP on `input` and `out` until `input` closes, which cancels every call. First deletes
/// the old logs of the sessions in `sessions_dir`.
pub fn serve<S: Subagent>(
  subagent: &S,
  sessions_dir: &Path,
  input: impl Read + Send + 'static,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  remove_old_logs(sessions_dir);
  let mut server = Server {
    subagent,
    client: "unknown".to_owned(),
  };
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

impl<S: Subagent> Server<'_, S> {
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
          match initialize_result(S::NAME, object.get("params")) {
            Ok(result) => {
              self.client = client_name(object.get("params"));
              rpc::write(out, &rpc::response(&id, &result))?;
            }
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
          let tools = tools_list(S::NAME, S::THINKING_LEVELS, &self.subagent.descriptions());
          rpc::write(out, &rpc::response(&id, &tools))?;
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
            eprintln!("subagent-mcp: cancel worker: {error}");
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
      "run" => validate_run(arguments, S::THINKING_LEVELS).map(ToolCall::Run),
      "compact" if self.subagent.descriptions().compact.is_some() => {
        validate_compact(arguments).map(ToolCall::Compact)
      }
      "list_models" => Ok(ToolCall::ListModels),
      "list_sessions" => {
        let result = self.subagent.list_sessions();
        rpc::write(out, &rpc::response(id, &result))?;
        return Ok(None);
      }
      other => {
        let text = format!("MCP error {}: Tool {other} not found", rpc::INVALID_PARAMS);
        rpc::write(out, &rpc::response(id, &tool_error(&text)))?;
        return Ok(None);
      }
    };
    let call = match call {
      Ok(call) => call,
      Err(error) => {
        let text = format!(
          "MCP error {}: Input validation error: Invalid arguments for tool {name}: {error}",
          rpc::INVALID_PARAMS
        );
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
    let Some((tool, progress_token)) = self.parse_tool_call(&id, params, out)? else {
      return Ok(());
    };
    let tool_use_id = params
      .and_then(|params| params.pointer("/_meta/claudecode~1toolUseId"))
      .and_then(Value::as_str)
      .map(str::to_owned);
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
    let done = events.clone();
    let mut call = Call {
      inputs: cancel_rx,
      sender: cancel_tx,
      client: self.client.clone(),
      tool_use_id,
      log: None,
      log_path: None,
      key,
      events: progress_enabled.then(|| events.clone()),
    };
    let subagent = self.subagent.clone();
    workers.push(thread::spawn(move || {
      let result = match tool {
        ToolCall::Run(input) => {
          let execution = subagent.run(&mut call, input);
          run_result(S::NAME, &call, execution)
        }
        ToolCall::Compact(input) => {
          let execution = subagent.compact(&mut call, input);
          run_result(S::NAME, &call, execution)
        }
        ToolCall::ListModels => subagent.list_models(&mut call),
      };
      let key = call.key;
      if let Err(error) = done.send(MainEvent::Done { key, result }) {
        eprintln!("subagent-mcp: deliver a tool result: {error}");
      }
    }));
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
          Err(error) => eprintln!("subagent-mcp: ignore an unreadable client message: {error}"),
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
      eprintln!("subagent-mcp: cancel worker: {error}");
    }
  }
}

fn client_name(params: Option<&Value>) -> String {
  params
    .and_then(|params| params.pointer("/clientInfo/name"))
    .and_then(Value::as_str)
    .map(short_text)
    .filter(|name| !name.is_empty())
    .unwrap_or_else(|| "unknown".to_owned())
}

fn initialize_result(
  name: &str,
  params: Option<&Value>,
) -> Result<Value, String> {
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
    "serverInfo": {"name": name, "version": SERVER_VERSION},
  }))
}

fn validate_run(
  arguments: &Map<String, Value>,
  thinking_levels: &[&str],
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
  let session_id = validate_session_id(arguments.get("session_id")).unwrap_or_else(|error| {
    errors.push(error);
    None
  });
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
  let thinking =
    validate_thinking(arguments.get("thinking"), thinking_levels).unwrap_or_else(|error| {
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

fn validate_compact(arguments: &Map<String, Value>) -> Result<CompactInput, String> {
  let session_id = validate_session_id(arguments.get("session_id"))?
    .ok_or("Invalid input: expected string, received undefined at session_id")?;
  let instructions = match arguments.get("instructions") {
    None => None,
    Some(Value::String(instructions)) => Some(instructions.clone()),
    Some(value) => {
      return Err(format!(
        "Invalid input: expected string, received {} at instructions",
        json_type(value)
      ));
    }
  };
  Ok(CompactInput {
    session_id,
    instructions,
  })
}

fn validate_session_id(value: Option<&Value>) -> Result<Option<String>, String> {
  match value {
    None => Ok(None),
    Some(Value::String(id)) if valid_session_id(id) => Ok(Some(id.clone())),
    Some(Value::String(_)) => Err(
      "invalid session_id: use letters, numbers, '.', '_' or '-', starting and ending with a letter or number"
        .to_owned(),
    ),
    Some(value) => Err(format!(
      "Invalid input: expected string, received {} at session_id",
      json_type(value)
    )),
  }
}

fn validate_thinking(
  value: Option<&Value>,
  levels: &[&str],
) -> Result<Option<String>, String> {
  match value {
    None => Ok(None),
    Some(Value::String(level)) if levels.is_empty() || levels.contains(&level.as_str()) => {
      Ok(Some(level.clone()))
    }
    Some(Value::String(_)) => Err(format!("must be one of {} at thinking", levels.join(", "))),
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

fn run_result(
  name: &str,
  call: &Call,
  execution: RunExecution,
) -> Value {
  let RunExecution {
    result,
    session_id,
    context,
  } = execution;
  match result {
    Ok(text) => {
      let text = if text.is_empty() {
        format!("({name} returned an empty answer)")
      } else {
        text
      };
      let mut blocks = vec![json!({"type": "text", "text": text})];
      if let Some(id) = session_id {
        blocks.push(json!({"type": "text", "text": format!("session_id: {id}")}));
      }
      if let Some(context) = context {
        blocks.push(json!({"type": "text", "text": format!("context: {context}")}));
      }
      json!({"content": blocks})
    }
    Err(RunFailure::Aborted) => run_error("The operation was aborted", call, session_id, context),
    Err(RunFailure::Message(message)) => run_error(&message, call, session_id, context),
  }
}

/// A new session that can't be continued is removed, and its log with it.
fn run_error(
  message: &str,
  call: &Call,
  session_id: Option<String>,
  context: Option<String>,
) -> Value {
  let mut text = message.to_owned();
  if let Some(path) = &call.log_path
    && path.exists()
  {
    text = format!("{text}\nLog: {}", path.display());
  }
  if let Some(id) = session_id {
    text = format!("{text}\nsession_id: {id}");
  }
  if let Some(context) = context {
    text = format!("{text}\ncontext: {context}");
  }
  tool_error(&text)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn negotiates_protocol_versions_and_rejects_malformed_initialize() {
    let supported = initialize_result(
      "s",
      Some(&json!({
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "t", "version": "1"},
      })),
    )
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
    let unknown = initialize_result(
      "s",
      Some(&json!({
        "protocolVersion": "1999-01-01",
        "capabilities": {},
        "clientInfo": {"name": "t", "version": "1"},
      })),
    )
    .unwrap_or_default();
    assert_eq!(
      unknown.get("protocolVersion").and_then(Value::as_str),
      Some(LATEST_PROTOCOL_VERSION)
    );
    assert!(initialize_result("s", None).is_err());
  }

  #[test]
  fn validates_run_arguments() -> anyhow::Result<()> {
    let args = json!({"prompt": "task", "read_only": true, "model": "a/b", "thinking": "high"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    let input = validate_run(arguments, &["low", "high"]).map_err(anyhow::Error::msg)?;
    assert_eq!(input.prompt, "task");
    assert_eq!(input.read_only, Some(true));
    assert_eq!(input.model.as_deref(), Some("a/b"));
    assert_eq!(input.thinking.as_deref(), Some("high"));

    let args = json!({"prompt": ""});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments, &["low", "high"])
        .err()
        .unwrap_or_default(),
      "Too small: expected string to have >=1 characters at prompt"
    );

    let args = json!({"prompt": "task", "model": "--flag"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments, &["low", "high"])
        .err()
        .unwrap_or_default(),
      "must be a model ID, not a flag at model"
    );

    let args = json!({"prompt": "task", "thinking": "huge"});
    let Some(arguments) = args.as_object() else {
      anyhow::bail!("expected object");
    };
    assert_eq!(
      validate_run(arguments, &["low", "high"])
        .err()
        .unwrap_or_default(),
      "must be one of low, high at thinking"
    );
    assert_eq!(
      validate_run(arguments, &[])
        .map_err(anyhow::Error::msg)?
        .thinking
        .as_deref(),
      Some("huge")
    );
    Ok(())
  }

  #[test]
  fn validates_compact_arguments() {
    let validate = |arguments: Value| {
      let arguments = arguments.as_object().cloned().unwrap_or_default();
      validate_compact(&arguments).map(|input| (input.session_id, input.instructions))
    };
    assert_eq!(
      validate(json!({"session_id": "1_a", "instructions": "keep"})),
      Ok(("1_a".to_owned(), Some("keep".to_owned())))
    );
    assert_eq!(
      validate(json!({"session_id": "1_a"})),
      Ok(("1_a".to_owned(), None))
    );
    for (arguments, error) in [
      (json!({}), "received undefined at session_id"),
      (json!({"session_id": "../a"}), "invalid session_id"),
      (
        json!({"session_id": "a", "instructions": 1}),
        "received number at instructions",
      ),
    ] {
      let result = validate(arguments);
      assert!(
        result
          .as_ref()
          .is_err_and(|message| message.contains(error)),
        "{result:?}"
      );
    }
  }
}
