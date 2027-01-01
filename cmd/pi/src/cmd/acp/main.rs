//! `pi --mode acp` is an [ACP](https://agentclientprotocol.com) agent over stdio, for editors.
//!
//! It translates between ACP and pi's RPC mode, running one `pi --mode rpc` child per
//! session in the session's folder. Pi's own tools read and write the disk; the editor's
//! file system and terminal are not used. Sessions are pi's normal sessions, so
//! `pi --resume` lists them too. Editors can list, load, resume, fork, rename and
//! delete them (deleting removes pi's session files, subagents included); a second
//! extension (`sessions.mjs`) looks them up with pi's own session code.
//!
//! A small pi extension, `lib/acp/index.ts` in the install folder, registers the editor's
//! MCP servers, tells the model about the editor's additional folders, and routes every tool
//! call through `pi --mode acp`, which allows it, rejects it or asks the editor, depending
//! on the session mode: `ask` (default), `accept-edits` (asks for edits outside the
//! session's folders) or `full`. Reads and searches never ask. Dialogs of the
//! user's other pi extensions become editor forms when the editor supports them. When the
//! editor supports subagents, the extension also registers a `subagent` tool; each child
//! runs as its own ACP session (`<parent>.sub<n>`) under its parent, and children are not
//! listed by `session/list`. Notifications, messages and errors of pi extensions, retries and
//! automatic compaction show in the chat. `/compact [instructions]` runs pi's compaction on
//! request; pi's other built-in commands are not offered.
//!
//! `pi --mode acp --login` opens pi's TUI to log in (`/login`); editors that support terminal
//! login run it for the user.

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::mpsc::Sender;
use std::thread;

use anyhow::Context;
use platform_exec::exec;
use platform_rpc as rpc;
use serde_json::Value;
use serde_json::json;

use super::permission;
use super::permission::Mode;
use super::session;
use super::session::Session;
use super::session::Tool;
use super::session::Turn;
use super::sessions;
use super::translate;
use crate::pi;

/// Title prefix of the extension's permission `select`; the rest is the tool call id.
const PERMISSION: &str = "pb-acp-permission:";
/// Title prefix of a `subagent` tool's `input`.
const SUBAGENT: &str = "pb-acp-subagent:";
/// Running children per root session.
const MAX_CHILDREN: usize = 4;

/// Run an ACP (Agent Client Protocol) agent over stdio, for editors such as Zed
#[derive(Debug, clap::Parser)]
#[command(name = "pi --mode acp", bin_name = "pi --mode acp")]
pub struct PiAcpCommand {
  /// Open pi to log in to a provider (`/login`) instead; editors with terminal login run this
  #[arg(long)]
  login: bool,
}

/// Everything the main thread reacts to; reader threads feed it.
pub enum Event {
  Editor(Value),
  EditorUnreadable(String),
  EditorEof,
  /// A record from the pi of a session, tagged with that pi's generation.
  Pi(String, u64, Value),
  PiExited(String, u64),
  /// The output of a `sessions.mjs` command.
  Helper(After, anyhow::Result<Value>),
}

/// What to do with the output of a `sessions.mjs` command.
pub enum After {
  List {
    editor: Value,
    cursor: usize,
  },
  /// `find` the session, then open it.
  Open {
    editor: Value,
    sid: String,
    params: Value,
    how: How,
  },
  Delete {
    editor: Value,
  },
  Title {
    editor: Value,
    title: String,
  },
}

impl After {
  fn editor(&self) -> &Value {
    match self {
      After::List { editor, .. }
      | After::Open { editor, .. }
      | After::Delete { editor }
      | After::Title { editor, .. } => editor,
    }
  }
}

pub enum How {
  Load,
  Resume,
  Fork,
}

pub fn main(args: &PiAcpCommand) -> anyhow::Result<()> {
  let lib_dir = pi::lib_dir()?;
  if args.login {
    match exec(&mut pi::pi_command(&lib_dir)).context("run pi")? {}
  }

  let (events, inbox) = mpsc::channel();
  let editor = events.clone();
  thread::spawn(move || read_editor(&editor));

  let mut agent = Agent {
    lib_dir,
    events,
    out: io::stdout(),
    out_error: None,
    sessions: HashMap::new(),
    pi_pending: HashMap::new(),
    requests: HashMap::new(),
    next_id: 0,
    elicitation: false,
    subagents: false,
  };
  for event in &inbox {
    match event {
      Event::Editor(msg) => agent.on_editor(&msg),
      Event::EditorUnreadable(e) => {
        agent.write(&rpc::error(&Value::Null, rpc::PARSE_ERROR, &e));
      }
      Event::EditorEof => break,
      Event::Pi(sid, generation, record) => {
        if agent
          .sessions
          .get(&sid)
          .is_some_and(|s| s.generation == generation)
        {
          agent.on_pi(&sid, &record);
        }
      }
      Event::PiExited(sid, generation) => agent.on_pi_exited(&sid, generation),
      Event::Helper(after, result) => agent.on_helper(after, result),
    }
    if agent.out_error.is_some() {
      break;
    }
  }

  let pis = agent
    .sessions
    .values_mut()
    .filter_map(|s| s.pi.take())
    .collect();
  session::stop(pis);
  match agent.out_error {
    Some(e) => Err(e).context("write to the editor"),
    None => Ok(()),
  }
}

fn read_editor(events: &Sender<Event>) {
  let mut reader = io::stdin().lock();
  let mut buf = Vec::new();
  loop {
    let event = match rpc::read_line(&mut reader, &mut buf) {
      Ok(Some([])) => continue,
      Ok(Some(line)) => match serde_json::from_slice(line) {
        Ok(msg) => Event::Editor(msg),
        Err(e) => Event::EditorUnreadable(e.to_string()),
      },
      Ok(None) => Event::EditorEof,
      Err(e) => {
        eprintln!("pi acp: read from the editor: {e}");
        Event::EditorEof
      }
    };
    let eof = matches!(event, Event::EditorEof);
    if events.send(event).is_err() || eof {
      return;
    }
  }
}

/// What to do with the response to a command sent to pi.
enum Then {
  /// Opening a saved session: note its children from `get_messages`, replay the
  /// conversation if `replay` (`session/load`, not `session/resume`), then continue as
  /// `Models`.
  Replay {
    editor: Value,
    replay: bool,
  },
  /// Opening a session: keep the models, then ask for the thinking levels. `load` leaves
  /// the session id out of the reply (`session/load` and `session/resume`).
  Models {
    editor: Value,
    load: bool,
  },
  /// Keep the thinking levels, then continue opening the session (`Some(load)`) or reply
  /// with the config options (`None`, after a model change).
  Levels {
    editor: Value,
    open: Option<bool>,
  },
  /// Reply to the request that opens the session, then list commands.
  State {
    editor: Value,
    load: bool,
  },
  Commands,
  Prompt,
  /// The response to a `compact` that ends a `/compact` turn.
  Compact,
  SetModel {
    editor: Value,
    value: String,
  },
  /// Reply with the config options.
  Options {
    editor: Value,
  },
  Title {
    editor: Value,
    title: String,
  },
  /// A steering message sent to a running turn: reply with its outcome.
  Steer {
    editor: Value,
  },
  Stats,
  /// A child's `get_state` before its prompt starts.
  ChildState {
    child: String,
  },
  /// The response to a child's `prompt`.
  ChildPrompt {
    child: String,
  },
  /// A child's `get_session_stats` after it settles.
  ChildStats {
    child: String,
    stop: Result<&'static str, String>,
    text: String,
  },
  Ignore,
}

impl Then {
  fn editor(&self) -> Option<&Value> {
    match self {
      Then::Replay { editor, .. }
      | Then::Models { editor, .. }
      | Then::Levels { editor, .. }
      | Then::State { editor, .. }
      | Then::SetModel { editor, .. }
      | Then::Options { editor }
      | Then::Title { editor, .. }
      | Then::Steer { editor } => Some(editor),
      Then::Commands
      | Then::Prompt
      | Then::Compact
      | Then::Stats
      | Then::ChildState { .. }
      | Then::ChildPrompt { .. }
      | Then::ChildStats { .. }
      | Then::Ignore => None,
    }
  }
}

/// A request sent to the editor for a dialog of pi's extensions.
struct Request {
  session: String,
  ui_id: Value,
  kind: Kind,
}

enum Kind {
  /// `session/request_permission` for our extension's tool call check.
  Permission { tool: String },
  /// `elicitation/create` for a dialog of another extension, with the dialog's method.
  Elicitation { method: String },
}

struct RpcError {
  code: i64,
  message: String,
}

impl From<anyhow::Error> for RpcError {
  fn from(e: anyhow::Error) -> Self {
    RpcError {
      code: rpc::INTERNAL_ERROR,
      message: format!("{e:#}"),
    }
  }
}

fn invalid(message: &str) -> RpcError {
  RpcError {
    code: rpc::INVALID_PARAMS,
    message: message.to_owned(),
  }
}

fn str_param<'a>(
  params: &'a Value,
  key: &str,
) -> Result<&'a str, RpcError> {
  params
    .get(key)
    .and_then(Value::as_str)
    .ok_or_else(|| invalid(&format!("missing {key}")))
}

fn cwd_param(params: &Value) -> Result<PathBuf, RpcError> {
  let cwd = PathBuf::from(str_param(params, "cwd")?);
  if !cwd.is_absolute() || !cwd.is_dir() {
    return Err(invalid("cwd must be an existing absolute folder"));
  }
  Ok(cwd)
}

fn directories_param(params: &Value) -> Result<Vec<PathBuf>, RpcError> {
  let mut directories = Vec::new();
  for dir in params
    .get("additionalDirectories")
    .and_then(Value::as_array)
    .into_iter()
    .flatten()
  {
    let dir = PathBuf::from(dir.as_str().unwrap_or_default());
    if !dir.is_absolute() || !dir.is_dir() {
      return Err(invalid(
        "additionalDirectories must be existing absolute folders",
      ));
    }
    directories.push(dir);
  }
  Ok(directories)
}

fn sid_param(params: &Value) -> Result<&str, RpcError> {
  let sid = str_param(params, "sessionId")?;
  if !session::valid_id(sid) {
    return Err(invalid("invalid sessionId"));
  }
  Ok(sid)
}

/// The session's config options: model and thinking level.
fn config_options(session: &Session) -> Value {
  let options: Vec<Value> = translate::model_option(&session.models, &session.model)
    .into_iter()
    .chain(translate::thought_option(&session.levels, &session.thought))
    .collect();
  Value::from(options)
}

fn permission_response(
  ui_id: &Value,
  allow: bool,
) -> Value {
  let value = if allow { "allow" } else { "reject" };
  json!({"type": "extension_ui_response", "id": ui_id, "value": value})
}

fn subagent_response(
  ui_id: &Value,
  result: &Value,
) -> Value {
  json!({"type": "extension_ui_response", "id": ui_id, "value": result.to_string()})
}

fn child_name(
  title: Option<&str>,
  task: &str,
) -> String {
  let label = title
    .map(sessions::clean_title)
    .filter(|label| !label.is_empty())
    .unwrap_or_else(|| sessions::clean_title(task));
  let label: String = label.chars().take(80).collect();
  format!("subagent: {label}")
}

/// Methods an editor may not send with a child's session id.
fn restricted_method(method: &str) -> bool {
  matches!(
    method,
    "session/prompt"
      | "session/load"
      | "session/resume"
      | "session/close"
      | "session/delete"
      | "session/set_mode"
      | "session/set_config_option"
      | "session/set_title"
  )
}

/// A parsed `pb-acp-subagent:` dialog payload.
struct SubagentDialog {
  tool_call: String,
  task: String,
  title: Option<String>,
  description: Option<String>,
  session: Option<String>,
}

impl SubagentDialog {
  fn parse(payload: &str) -> Option<Self> {
    let value: Value = serde_json::from_str(payload).ok()?;
    let text = |key: &str| {
      value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
    };
    Some(SubagentDialog {
      tool_call: text("toolCallId")?,
      task: text("task")?,
      title: text("title"),
      description: text("description"),
      session: text("session"),
    })
  }
}

struct Agent<W = io::Stdout> {
  lib_dir: PathBuf,
  events: Sender<Event>,
  out: W,
  /// Set once writing to the editor fails; the main loop then stops.
  out_error: Option<io::Error>,
  sessions: HashMap<String, Session>,
  /// Commands sent to pi, by their `id`: the session and what to do with the response.
  pi_pending: HashMap<String, (String, Then)>,
  /// Dialog requests sent to the editor, by JSON-RPC id.
  requests: HashMap<u64, Request>,
  next_id: u64,
  /// The editor shows elicitation forms.
  elicitation: bool,
  /// The editor understands subagent child sessions.
  subagents: bool,
}

impl<W: io::Write> Agent<W> {
  fn write(
    &mut self,
    msg: &Value,
  ) {
    if self.out_error.is_none()
      && let Err(e) = rpc::write(&mut self.out, msg)
    {
      self.out_error = Some(e);
    }
  }

  fn reply(
    &mut self,
    id: &Value,
    result: &Value,
  ) {
    self.write(&rpc::response(id, result));
  }

  fn reply_error(
    &mut self,
    id: &Value,
    message: &str,
  ) {
    self.write(&rpc::error(id, rpc::INTERNAL_ERROR, message));
  }

  fn update(
    &mut self,
    sid: &str,
    update: &Value,
  ) {
    self.write(&rpc::notification(
      "session/update",
      &json!({"sessionId": sid, "update": update}),
    ));
  }

  fn session(
    &mut self,
    sid: &str,
  ) -> Result<&mut Session, RpcError> {
    self
      .sessions
      .get_mut(sid)
      .ok_or_else(|| invalid(&format!("unknown session {sid}")))
  }

  /// Sends a command to the session's pi; `then` handles its response.
  fn pi(
    &mut self,
    sid: &str,
    mut command: Value,
    then: Then,
  ) -> anyhow::Result<()> {
    self.next_id += 1;
    let id = format!("pb-{}", self.next_id);
    command["id"] = json!(id);
    self
      .sessions
      .get_mut(sid)
      .context("unknown session")?
      .send(&command)?;
    self.pi_pending.insert(id, (sid.to_owned(), then));
    Ok(())
  }

  /// Like `pi`, but a failure goes to the editor's request that the command serves.
  fn chain(
    &mut self,
    sid: &str,
    command: Value,
    then: Then,
  ) {
    let editor = then.editor().cloned();
    if let Err(e) = self.pi(sid, command, then) {
      match editor {
        Some(editor) => self.reply_error(&editor, &format!("{e:#}")),
        None => eprintln!("pi acp: {e:#}"),
      }
    }
  }

  /// Starts the session's pi unless it is running (after a crash, it resumes the session).
  fn ensure_running(
    &mut self,
    sid: &str,
  ) -> anyhow::Result<()> {
    if self.sessions.get(sid).is_some_and(|s| s.pi.is_some()) {
      return Ok(());
    }
    let extension = self.lib_dir.join("acp");
    let cmd = pi::pi_command(&self.lib_dir);
    self.next_id += 1;
    let session = self.sessions.get_mut(sid).context("unknown session")?;
    session.spawn(cmd, sid, &extension, self.next_id, &self.events)
  }

  /// Runs a `sessions.mjs` command on a worker thread, in `cwd` when given; its output
  /// arrives as `Event::Helper`.
  fn helper(
    &self,
    cwd: Option<PathBuf>,
    command: Value,
    after: After,
  ) {
    let lib_dir = self.lib_dir.clone();
    let events = self.events.clone();
    thread::spawn(move || {
      let output = sessions::run(&lib_dir, cwd.as_deref(), &command);
      if events.send(Event::Helper(after, output)).is_err() {
        eprintln!("pi acp: a session lookup finished after shutdown");
      }
    });
  }

  fn on_helper(
    &mut self,
    after: After,
    output: anyhow::Result<Value>,
  ) {
    let output = match output {
      Ok(output) => output,
      Err(e) => {
        self.reply_error(after.editor(), &format!("{e:#}"));
        return;
      }
    };
    match after {
      After::List { editor, cursor } => self.reply(&editor, &sessions::page(&output, cursor)),
      After::Delete { editor } => self.reply(&editor, &json!({})),
      After::Title { editor, title } => {
        if output.is_null() {
          self.write(&rpc::error(
            &editor,
            rpc::RESOURCE_NOT_FOUND,
            "no such session",
          ));
        } else {
          self.reply(&editor, &json!({"title": title}));
        }
      }
      After::Open {
        editor,
        sid,
        params,
        how,
      } => {
        let Value::String(path) = output else {
          let message = format!("no session {sid} in this folder");
          self.write(&rpc::error(&editor, rpc::RESOURCE_NOT_FOUND, &message));
          return;
        };
        let models = json!({"type": "get_available_models"});
        let opened = match how {
          How::Load | How::Resume => {
            let then = Then::Replay {
              editor: editor.clone(),
              replay: matches!(how, How::Load),
            };
            self.open(&sid, &params, None, json!({"type": "get_messages"}), then)
          }
          How::Fork => {
            let then = Then::Models {
              editor: editor.clone(),
              load: false,
            };
            self.open(&session::new_id(), &params, Some(path), models, then)
          }
        };
        if let Err(e) = opened {
          self.write(&rpc::error(&editor, e.code, &e.message));
        }
      }
    }
  }

  fn on_editor(
    &mut self,
    msg: &Value,
  ) {
    let params = msg.get("params").unwrap_or(&Value::Null);
    match (msg.get("method").and_then(Value::as_str), msg.get("id")) {
      (Some(method), Some(id)) => match self.on_request(method, id, params) {
        Ok(Some(result)) => self.reply(id, &result),
        Ok(None) => {}
        Err(e) => self.write(&rpc::error(id, e.code, &e.message)),
      },
      (Some("session/cancel"), None) => {
        if let Some(sid) = params.get("sessionId").and_then(Value::as_str) {
          self.cancel(sid);
        }
      }
      (Some(_), None) => {}
      (None, Some(id)) => self.on_answer(id, msg.get("result")),
      (None, None) => eprintln!("pi acp: ignored a message without method or id"),
    }
  }

  /// Handles an editor request; `Ok(None)` means the reply comes later.
  fn on_request(
    &mut self,
    method: &str,
    id: &Value,
    params: &Value,
  ) -> Result<Option<Value>, RpcError> {
    if restricted_method(method)
      && let Some(sid) = params.get("sessionId").and_then(Value::as_str)
      && (session::is_child(sid)
        || self
          .sessions
          .get(sid)
          .is_some_and(|session| session.parent.is_some()))
    {
      return Err(invalid("not allowed for a subagent session"));
    }
    match method {
      "initialize" => {
        self.elicitation = params
          .pointer("/clientCapabilities/elicitation/form")
          .is_some_and(|form| !form.is_null());
        self.subagents = params
          .pointer("/clientCapabilities/subagents")
          .is_some_and(|cap| !cap.is_null());
        Ok(Some(initialize(params)))
      }
      "authenticate" => Ok(Some(json!({}))),
      "session/new" => {
        let sid = session::new_id();
        let then = Then::Models {
          editor: id.clone(),
          load: false,
        };
        let command = json!({"type": "get_available_models"});
        self.open(&sid, params, None, command, then)?;
        Ok(None)
      }
      "session/load" | "session/resume" | "session/fork" | "session/list" | "session/delete"
      | "session/set_title" => self.on_saved_session(method, id, params),
      "session/prompt" => {
        let sid = str_param(params, "sessionId")?;
        if self.session(sid)?.turn.is_some() {
          return Err(invalid("a prompt is already running in this session"));
        }
        self.start_turn(sid, Some(id.clone()), params.get("prompt"))?;
        Ok(None)
      }
      "session/close" => {
        self.close(str_param(params, "sessionId")?);
        Ok(Some(json!({})))
      }
      "session/set_mode" => {
        let sid = str_param(params, "sessionId")?;
        let mode =
          Mode::parse(str_param(params, "modeId")?).ok_or_else(|| invalid("unknown mode"))?;
        self.session(sid)?.mode = mode;
        Ok(Some(json!({})))
      }
      "session/set_config_option" => self.on_config_option(id, params),
      // opencode's extension for steering a running turn
      "_session/steering" => self.on_steering(id, params),
      _ => Err(RpcError {
        code: rpc::METHOD_NOT_FOUND,
        message: format!("unknown method {method}"),
      }),
    }
  }

  /// Steers the running turn. Idle, the message starts a turn of its own, so it is not
  /// lost to a queue that no prompt would drain.
  fn on_steering(
    &mut self,
    id: &Value,
    params: &Value,
  ) -> Result<Option<Value>, RpcError> {
    let sid = str_param(params, "sessionId")?;
    let session = self.session(sid)?;
    let running = session.running();
    let busy = session.parent.is_some() || session.turn.is_some();
    if running {
      let (message, images) = session::prompt_input(params.get("prompt"));
      let command = json!({"type": "steer", "message": message, "images": images});
      self.pi(sid, command, Then::Steer { editor: id.clone() })?;
      return Ok(None);
    }
    if busy {
      return Ok(Some(json!({"outcome": "failed"})));
    }
    let prompt_required = params
      .pointer("/_meta/steering/idleBehavior")
      .and_then(Value::as_str)
      == Some("promptRequired");
    if prompt_required {
      return Ok(Some(
        json!({"outcome": "promptRequired", "reason": "noRunningTurn"}),
      ));
    }
    self.start_turn(sid, None, params.get("prompt"))?;
    Ok(Some(json!({"outcome": "startedNewTurn", "detached": true})))
  }

  /// Sends the prompt of a new turn to the session's pi; a turn without an editor request
  /// is steered, as pi would refuse a prompt while an extension's run is still streaming.
  /// A `/compact` prompt without images is sent as pi's `compact` instead.
  fn start_turn(
    &mut self,
    sid: &str,
    editor: Option<Value>,
    prompt: Option<&Value>,
  ) -> Result<(), RpcError> {
    self.ensure_running(sid)?;
    let (message, images) = session::prompt_input(prompt);
    let compact = if images.is_empty() {
      session::compact_instructions(&message)
    } else {
      None
    };
    let detached = editor.is_none();
    let session = self.session(sid)?;
    session.turn = Some(Turn {
      editor,
      compacting: compact.is_some(),
    });
    session.cancelled = false;
    session.last_assistant = None;
    let (command, then) = if let Some(instructions) = compact {
      let mut command = json!({"type": "compact"});
      if !instructions.is_empty() {
        command["customInstructions"] = json!(instructions);
      }
      (command, Then::Compact)
    } else {
      let mut command = json!({"type": "prompt", "message": message, "images": images});
      if detached {
        command["streamingBehavior"] = json!("steer");
      }
      (command, Then::Prompt)
    };
    if let Err(e) = self.pi(sid, command, then) {
      self.session(sid)?.turn = None;
      return Err(e.into());
    }
    Ok(())
  }

  /// Ends a turn: a request id gets the stop reason or the error; a turn without one
  /// shows an error in the chat.
  fn end_turn(
    &mut self,
    sid: &str,
    turn: Turn,
    result: Result<&str, &str>,
  ) {
    match (turn.editor, result) {
      (Some(editor), Ok(reason)) => self.reply(&editor, &json!({"stopReason": reason})),
      (Some(editor), Err(message)) => self.reply_error(&editor, message),
      (None, Ok(_)) => {}
      (None, Err(message)) => {
        let text = format!("Error: {message}");
        self.update(sid, &translate::chunk("agent_message_chunk", &text));
      }
    }
  }

  fn on_config_option(
    &mut self,
    id: &Value,
    params: &Value,
  ) -> Result<Option<Value>, RpcError> {
    let sid = str_param(params, "sessionId")?;
    let value = str_param(params, "value")?;
    let (command, then) = match str_param(params, "configId")? {
      "model" => {
        let (provider, model) = value
          .split_once('/')
          .ok_or_else(|| invalid("unknown model"))?;
        let command = json!({"type": "set_model", "provider": provider, "modelId": model});
        let then = Then::SetModel {
          editor: id.clone(),
          value: value.to_owned(),
        };
        (command, then)
      }
      "thought_level" => {
        let known = self
          .session(sid)?
          .levels
          .get("levels")
          .and_then(Value::as_array)
          .is_some_and(|levels| levels.iter().any(|level| level == value));
        if !known {
          return Err(invalid("unknown thinking level"));
        }
        let command = json!({"type": "set_thinking_level", "level": value});
        (command, Then::Options { editor: id.clone() })
      }
      _ => return Err(invalid("unknown config option")),
    };
    self.session(sid)?;
    self.ensure_running(sid)?;
    self.pi(sid, command, then)?;
    Ok(None)
  }

  /// Requests about pi's saved sessions, which look them up with `sessions.mjs` first (pi
  /// would quietly start a new session for an unknown id). The reply comes later.
  fn on_saved_session(
    &mut self,
    method: &str,
    id: &Value,
    params: &Value,
  ) -> Result<Option<Value>, RpcError> {
    match method {
      "session/load" | "session/resume" | "session/fork" => {
        let sid = sid_param(params)?;
        let cwd = cwd_param(params)?;
        directories_param(params)?;
        let how = match method {
          "session/load" => How::Load,
          "session/resume" => How::Resume,
          _ => How::Fork,
        };
        let command = json!(["find", cwd, sid]);
        let after = After::Open {
          editor: id.clone(),
          sid: sid.to_owned(),
          params: params.clone(),
          how,
        };
        self.helper(Some(cwd), command, after);
        Ok(None)
      }
      "session/list" => {
        let cursor = sessions::cursor(params).ok_or_else(|| invalid("invalid cursor"))?;
        let cwd = match params.get("cwd") {
          None | Some(Value::Null) => None,
          Some(_) => Some(cwd_param(params)?),
        };
        let command = json!(["list", cwd]);
        let after = After::List {
          editor: id.clone(),
          cursor,
        };
        self.helper(cwd, command, after);
        Ok(None)
      }
      "session/delete" => {
        let sid = sid_param(params)?;
        self.close(sid);
        let after = After::Delete { editor: id.clone() };
        self.helper(None, json!(["delete", sid]), after);
        Ok(None)
      }
      "session/set_title" => {
        let sid = sid_param(params)?;
        let title = sessions::clean_title(str_param(params, "title")?);
        if title.is_empty() {
          return Err(invalid("the title is empty"));
        }
        // Pi appends to the file of a session it runs, so a running one is renamed through it
        if self.sessions.contains_key(sid) {
          self.ensure_running(sid)?;
          let command = json!({"type": "set_session_name", "name": title});
          let then = Then::Title {
            editor: id.clone(),
            title,
          };
          self.pi(sid, command, then)?;
        } else {
          let command = json!(["title", sid, title]);
          let after = After::Title {
            editor: id.clone(),
            title,
          };
          self.helper(None, command, after);
        }
        Ok(None)
      }
      _ => Err(RpcError {
        code: rpc::METHOD_NOT_FOUND,
        message: format!("unknown method {method}"),
      }),
    }
  }

  fn remember_children(
    &mut self,
    sid: &str,
    data: &Value,
  ) {
    let max = session::max_child(data, sid);
    if max > 0
      && let Some(session) = self.sessions.get_mut(sid)
    {
      session.next_child = session.next_child.max(max);
    }
    for message in data
      .get("messages")
      .and_then(Value::as_array)
      .into_iter()
      .flatten()
    {
      let Some(child) = message
        .pointer("/details/sessionId")
        .and_then(Value::as_str)
      else {
        continue;
      };
      if session::is_child_of(sid, child)
        && !self.sessions.contains_key(child)
        && let Some(parent) = self.sessions.get(sid)
      {
        let child_session = Session::child(parent, sid, None);
        self.sessions.insert(child.to_owned(), child_session);
      }
    }
  }

  /// Starts a session's pi (replacing any open session with the id) and sends it the
  /// first command of opening the session. A fork copies the session file `fork_from`.
  fn open(
    &mut self,
    sid: &str,
    params: &Value,
    fork_from: Option<String>,
    command: Value,
    then: Then,
  ) -> Result<(), RpcError> {
    let cwd = cwd_param(params)?;
    let directories = directories_param(params)?;
    self.close(sid);
    let session = Session::new(
      cwd,
      directories,
      params.get("mcpServers"),
      fork_from,
      self.subagents,
    );
    self.sessions.insert(sid.to_owned(), session);
    let started = self
      .ensure_running(sid)
      .and_then(|()| self.pi(sid, command, then));
    if let Err(e) = started {
      self.close(sid);
      return Err(e.into());
    }
    Ok(())
  }

  fn cancel(
    &mut self,
    sid: &str,
  ) {
    let Some(session) = self.sessions.get(sid) else {
      return;
    };
    let is_child = session.parent.is_some();
    if is_child {
      if session.work.is_none() || session.pi.is_none() {
        return;
      }
      if let Some(session) = self.sessions.get_mut(sid) {
        session.cancelled = true;
      }
      self.reject_pending(sid);
      self.abort(sid);
      return;
    }
    let children = self.running_children(sid);
    if session.turn.is_none() && children.is_empty() {
      return;
    }
    if session.turn.is_some() {
      if let Some(session) = self.sessions.get_mut(sid) {
        session.cancelled = true;
      }
      self.reject_pending(sid);
    }
    for child in children {
      self.cancel_child(&child);
    }
    self.abort(sid);
  }

  fn cancel_child(
    &mut self,
    child: &str,
  ) {
    let active = self
      .sessions
      .get(child)
      .is_some_and(|session| session.work.is_some() && session.pi.is_some());
    if !active {
      return;
    }
    if let Some(session) = self.sessions.get_mut(child) {
      session.cancelled = true;
    }
    self.reject_pending(child);
    self.abort(child);
  }

  /// Pi keeps queued steering messages across an abort and delivers them with the next
  /// prompt, so the queue is cleared first.
  fn abort(
    &mut self,
    sid: &str,
  ) {
    self.chain(sid, json!({"type": "clear_queue"}), Then::Ignore);
    self.chain(sid, json!({"type": "abort"}), Then::Ignore);
  }

  fn reject_pending(
    &mut self,
    sid: &str,
  ) {
    let pending: Vec<u64> = self
      .requests
      .iter()
      .filter(|(_, r)| r.session == sid)
      .map(|(id, _)| *id)
      .collect();
    for id in pending {
      if let Some(request) = self.requests.remove(&id) {
        let response = match request.kind {
          Kind::Permission { .. } => permission_response(&request.ui_id, false),
          Kind::Elicitation { method } => {
            translate::elicitation_answer(&request.ui_id, &method, None)
          }
        };
        self.send_pi(sid, &response);
      }
    }
  }

  fn running_children(
    &self,
    parent: &str,
  ) -> Vec<String> {
    self
      .sessions
      .iter()
      .filter(|(_, session)| session.parent.as_deref() == Some(parent) && session.work.is_some())
      .map(|(id, _)| id.clone())
      .collect()
  }

  fn descendants(
    &self,
    parent: &str,
  ) -> Vec<String> {
    self
      .sessions
      .iter()
      .filter(|(_, session)| session.parent.as_deref() == Some(parent))
      .map(|(id, _)| id.clone())
      .collect()
  }

  /// Ends a session: its prompt is cancelled and its pi stopped, along with every
  /// descendant session.
  fn close(
    &mut self,
    sid: &str,
  ) {
    let children = self.descendants(sid);
    for child in children {
      let work = self.sessions.get_mut(&child).and_then(|s| s.work.take());
      if let Some(work) = work {
        self.update(
          &work.parent,
          &translate::subagent_idle(&child, &Ok("cancelled")),
        );
      }
      self.close(&child);
    }
    let Some(mut session) = self.sessions.remove(sid) else {
      return;
    };
    if let Some(turn) = session.turn.take() {
      self.end_turn(sid, turn, Ok("cancelled"));
    }
    self.fail_pending(sid, "the session was closed");
    if let Some(pi) = session.pi {
      // In the background: a pi that ignores its closed stdin holds the loop for the grace period.
      thread::spawn(move || session::stop(vec![pi]));
    }
  }

  /// Fails every pi command and dialog request still open for a session.
  fn fail_pending(
    &mut self,
    sid: &str,
    message: &str,
  ) {
    let ids: Vec<String> = self
      .pi_pending
      .iter()
      .filter(|(_, (s, _))| s == sid)
      .map(|(id, _)| id.clone())
      .collect();
    for id in ids {
      if let Some((_, then)) = self.pi_pending.remove(&id)
        && let Some(editor) = then.editor()
      {
        self.reply_error(editor, message);
      }
    }
    self.requests.retain(|_, r| r.session != sid);
  }

  fn on_pi_exited(
    &mut self,
    sid: &str,
    generation: u64,
  ) {
    let Some(session) = self.sessions.get_mut(sid) else {
      return;
    };
    if session.generation != generation {
      return;
    }
    let status = session
      .pi
      .take()
      .map_or_else(String::new, session::Pi::wait);
    let turn = session.turn.take();
    let is_child = session.parent.is_some();
    let work = session.work.take();
    self.fail_tools(sid);
    let message = format!("pi exited ({status}); the next prompt restarts it");
    eprintln!("pi acp: {message}");
    self.fail_pending(sid, &message);
    if is_child {
      if let Some(session) = self.sessions.get_mut(sid) {
        session.cancelled = false;
        session.last_assistant = None;
      }
      if let Some(work) = work {
        let stop: Result<&'static str, String> = Err(message.clone());
        self.update(&work.parent, &translate::subagent_idle(sid, &stop));
        let result = json!({"ok": false, "sessionId": sid, "error": message});
        self.send_pi(&work.parent, &subagent_response(&work.ui_id, &result));
      }
    } else {
      if let Some(turn) = turn {
        self.end_turn(sid, turn, Err(message.as_str()));
      }
      let children = self.running_children(sid);
      for child in children {
        self.stop_child(&child);
        self.finish_child_stopped(
          &child,
          &Ok("cancelled"),
          &json!({"ok": false, "sessionId": child, "error": "the parent session exited"}),
        );
      }
    }
  }

  fn stop_child(
    &mut self,
    child: &str,
  ) {
    self.reject_pending(child);
    self.stop_child_pi(child);
  }

  fn stop_child_pi(
    &mut self,
    child: &str,
  ) {
    let Some(session) = self.sessions.get_mut(child) else {
      return;
    };
    if let Some(pi) = session.pi.take() {
      self.next_id += 1;
      session.generation = self.next_id;
      thread::spawn(move || session::stop(vec![pi]));
    }
    session.turn = None;
    session.cancelled = false;
    session.last_assistant = None;
    self.fail_tools(child);
  }

  /// Reports every tool call of a session as failed, as its pi will not finish them.
  fn fail_tools(
    &mut self,
    sid: &str,
  ) {
    let Some(session) = self.sessions.get_mut(sid) else {
      return;
    };
    let tools = std::mem::take(&mut session.tools);
    for id in tools.into_keys() {
      self.update(
        sid,
        &json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "failed"}),
      );
    }
  }

  fn finish_child_stopped(
    &mut self,
    child: &str,
    stop: &Result<&'static str, String>,
    result: &Value,
  ) {
    let Some(work) = self.sessions.get_mut(child).and_then(|s| s.work.take()) else {
      return;
    };
    self.stop_child_pi(child);
    self.update(&work.parent, &translate::subagent_idle(child, stop));
    if self
      .sessions
      .get(&work.parent)
      .is_some_and(|session| session.pi.is_some())
    {
      self.send_pi(&work.parent, &subagent_response(&work.ui_id, result));
    }
  }

  fn deliver_child(
    &mut self,
    child: &str,
    stop: &Result<&'static str, String>,
    text: &str,
    usage: Option<Value>,
  ) {
    let Some(work) = self.sessions.get_mut(child).and_then(|s| s.work.take()) else {
      return;
    };
    self.stop_child_pi(child);
    let result = match stop {
      Ok("cancelled") => json!({"ok": false, "sessionId": child, "error": "cancelled by the user"}),
      Ok(reason) => {
        let mut result = json!({
          "ok": true,
          "sessionId": child,
          "text": text,
          "stopReason": reason,
        });
        if let Some(usage) = usage {
          result["usage"] = usage;
        }
        result
      }
      Err(message) => json!({"ok": false, "sessionId": child, "error": message}),
    };
    self.update(&work.parent, &translate::subagent_idle(child, stop));
    if self
      .sessions
      .get(&work.parent)
      .is_some_and(|session| session.pi.is_some())
    {
      self.send_pi(&work.parent, &subagent_response(&work.ui_id, &result));
    }
  }

  fn fail_subagent(
    &mut self,
    child: &str,
    message: &str,
  ) {
    self.finish_child_stopped(
      child,
      &Err(message.to_owned()),
      &json!({"ok": false, "sessionId": child, "error": message}),
    );
  }

  /// Shows a status record in the chat, or holds it until the editor knows the session.
  fn on_status(
    &mut self,
    sid: &str,
    record: &Value,
  ) {
    let Some(update) = translate::status(record) else {
      return;
    };
    if let Some(held) = self.sessions.get_mut(sid).and_then(|s| s.held.as_mut()) {
      held.push(record.clone());
      return;
    }
    self.update(sid, &update);
  }

  /// Shows the status records held for a session that the editor has just learned of.
  fn send_held(
    &mut self,
    sid: &str,
  ) {
    let held = self
      .sessions
      .get_mut(sid)
      .and_then(|s| s.held.take())
      .unwrap_or_default();
    for update in held.iter().filter_map(translate::status) {
      self.update(sid, &update);
    }
  }

  fn on_pi(
    &mut self,
    sid: &str,
    record: &Value,
  ) {
    self.on_status(sid, record);
    let field = |key: &str| record.get(key).and_then(Value::as_str);
    match field("type") {
      Some("response") => {
        if let Some((_, then)) = field("id").and_then(|id| self.pi_pending.remove(id)) {
          self.on_pi_response(sid, then, record);
        }
      }
      Some("message_update") => {
        if let Some(update) = translate::message_chunk(record) {
          self.update(sid, &update);
        }
      }
      Some("message_end") => {
        let message = record.get("message");
        if message.and_then(|m| m.get("role")).and_then(Value::as_str) == Some("assistant")
          && let Some(session) = self.sessions.get_mut(sid)
        {
          session.last_assistant = message.cloned();
        }
      }
      Some("tool_execution_start") => {
        let (Some(id), Some(name), Some(session)) = (
          field("toolCallId"),
          field("toolName"),
          self.sessions.get_mut(sid),
        ) else {
          return;
        };
        let args = record.get("args").unwrap_or(&Value::Null);
        let diffs = permission::diffs(name, args, &session.cwd);
        let call = translate::tool_call(id, name, args, &session.cwd, &diffs);
        session.tools.insert(
          id.to_owned(),
          Tool {
            call: call.clone(),
            name: name.to_owned(),
            diffs,
            session: None,
          },
        );
        self.update(sid, &call);
      }
      Some("tool_execution_update") => self.update(sid, &translate::tool_progress(record)),
      Some("tool_execution_end") => {
        let Some(id) = field("toolCallId") else {
          return;
        };
        let tool = self.sessions.get_mut(sid).and_then(|s| s.tools.remove(id));
        let is_error = record.get("isError").and_then(Value::as_bool) == Some(true);
        let child = tool.as_ref().and_then(|tool| tool.session.clone());
        let diffs = tool.map_or_else(Vec::new, |tool| tool.diffs);
        let mut end = translate::tool_end(id, record.get("result"), is_error, &diffs);
        if self.subagents {
          translate::with_session_ref(&mut end, child.as_deref());
        }
        self.update(sid, &end);
      }
      Some("session_info_changed") => self.update(sid, &translate::session_info(record)),
      // Also pi's own changes, e.g. a new model clamping the level; none before the
      // session has opened, when the editor does not know its id yet
      Some("thinking_level_changed") => {
        let Some(session) = self.sessions.get_mut(sid) else {
          return;
        };
        let Some(level) = field("level").filter(|_| !session.thought.is_empty()) else {
          return;
        };
        session.thought = level.to_owned();
        let update = json!({"sessionUpdate": "config_option_update", "configOptions": config_options(session)});
        self.update(sid, &update);
      }
      Some("agent_settled") => {
        let aborted = record.get("aborted").and_then(Value::as_bool) == Some(true);
        self.settle(sid, aborted);
      }
      Some("extension_ui_request") => self.on_ui_request(sid, record),
      Some("extension_error") => eprintln!("pi acp: extension error: {record}"),
      _ => {}
    }
  }

  fn settle(
    &mut self,
    sid: &str,
    aborted: bool,
  ) {
    let Some(session) = self.sessions.get_mut(sid) else {
      return;
    };
    if session.parent.is_some() {
      if session.work.is_none() {
        return;
      }
      let stop = translate::stop_reason(
        session.cancelled || aborted,
        session.last_assistant.as_ref(),
      );
      let text = session
        .last_assistant
        .as_ref()
        .map_or_default(translate::assistant_text);
      session.cancelled = false;
      session.turn = None;
      self.chain(
        sid,
        json!({"type": "get_session_stats"}),
        Then::ChildStats {
          child: sid.to_owned(),
          stop,
          text,
        },
      );
      return;
    }
    // A compaction ends with its own response, not with pi settling
    let Some(turn) = session.turn.take_if(|turn| !turn.compacting) else {
      return;
    };
    let stop = translate::stop_reason(
      session.cancelled || aborted,
      session.last_assistant.as_ref(),
    );
    session.cancelled = false;
    session.last_assistant = None;
    self.end_turn(sid, turn, stop.as_deref().map_err(String::as_str));
    self.chain(sid, json!({"type": "get_session_stats"}), Then::Stats);
  }

  fn replay_open(
    &mut self,
    sid: &str,
    editor: Value,
    data: &Value,
    replay: bool,
  ) {
    self.remember_children(sid, data);
    if replay && let Some(session) = self.sessions.get_mut(sid) {
      // Pi stores a custom message before it emits its message_end, so the replayed history
      // already has the ones held
      if let Some(held) = session.held.as_mut() {
        held.retain(|record| record.get("type").and_then(Value::as_str) != Some("message_end"));
      }
      for update in translate::replay(data, &session.cwd, self.subagents) {
        self.update(sid, &update);
      }
    }
    let then = Then::Models { editor, load: true };
    self.chain(sid, json!({"type": "get_available_models"}), then);
  }

  fn on_pi_failed(
    &mut self,
    then: Then,
    error: &str,
  ) {
    match then {
      Then::ChildState { child } | Then::ChildPrompt { child } => {
        self.fail_subagent(&child, error);
      }
      Then::ChildStats { child, stop, text } => {
        self.deliver_child(&child, &stop, &text, None);
      }
      Then::Models { .. } | Then::Levels { .. } | Then::Prompt | Then::Compact => {}
      Then::Steer { editor } => {
        eprintln!("pi acp: pi refused a steering message: {error}");
        self.reply(&editor, &json!({"outcome": "failed"}));
      }
      other => match other.editor() {
        Some(editor) => self.reply_error(editor, error),
        None => eprintln!("pi acp: {error}"),
      },
    }
  }

  fn on_child_response(
    &mut self,
    then: Then,
    data: &Value,
  ) -> Option<Then> {
    match then {
      Then::ChildState { child } => {
        let modeled = data
          .get("model")
          .and_then(translate::model_value)
          .unwrap_or_default();
        let thought = data
          .get("thinkingLevel")
          .and_then(Value::as_str)
          .unwrap_or_default();
        let options = translate::child_config_options(&modeled, thought);
        let session = self.sessions.get_mut(&child)?;
        session.model = modeled;
        thought.clone_into(&mut session.thought);
        let parent = session.parent.clone()?;
        let task = session.work.as_ref()?.task.clone();
        if !options.is_empty() {
          self.update(
            &child,
            &json!({"sessionUpdate": "config_option_update", "configOptions": options}),
          );
        }
        self.next_id += 1;
        let message_id = format!("msg-{}", self.next_id);
        self.update(
          &child,
          &translate::session_message(&parent, &child, &message_id, &task),
        );
        self.chain(
          &child,
          json!({"type": "prompt", "message": task}),
          Then::ChildPrompt {
            child: child.clone(),
          },
        );
        None
      }
      Then::ChildPrompt { .. } => None,
      Then::ChildStats { child, stop, text } => {
        let usage = self.sessions.get(&child).and_then(|session| {
          translate::usage_record(data, &session.model, session.last_assistant.as_ref())
        });
        self.deliver_child(&child, &stop, &text, usage);
        None
      }
      then => Some(then),
    }
  }

  fn on_pi_response(
    &mut self,
    sid: &str,
    then: Then,
    record: &Value,
  ) {
    let ok = record.get("success").and_then(Value::as_bool) == Some(true);
    let data = record.get("data").unwrap_or(&Value::Null);
    let error = record
      .get("error")
      .and_then(Value::as_str)
      .unwrap_or("pi rejected the command");
    if !ok
      && !matches!(
        then,
        Then::Models { .. } | Then::Levels { .. } | Then::Prompt | Then::Compact
      )
    {
      self.on_pi_failed(then, error);
      return;
    }
    let Some(then) = self.on_child_response(then, data) else {
      return;
    };
    let Some(session) = self.sessions.get_mut(sid) else {
      return;
    };
    match then {
      Then::Replay { editor, replay } => self.replay_open(sid, editor, data, replay),
      Then::Models { editor, load } => {
        // Without models (e.g. nothing logged in yet) the session still opens
        session.models = data.clone();
        let then = Then::Levels {
          editor,
          open: Some(load),
        };
        self.chain(sid, json!({"type": "get_available_thinking_levels"}), then);
      }
      Then::Levels { editor, open } => {
        session.levels = data.clone();
        if let Some(load) = open {
          let then = Then::State { editor, load };
          self.chain(sid, json!({"type": "get_state"}), then);
        } else {
          let result = json!({"configOptions": config_options(session)});
          self.reply(&editor, &result);
        }
      }
      Then::State { editor, load } => {
        session.model = data
          .get("model")
          .and_then(translate::model_value)
          .unwrap_or_default();
        data
          .get("thinkingLevel")
          .and_then(Value::as_str)
          .unwrap_or_default()
          .clone_into(&mut session.thought);
        let mut result =
          json!({"modes": session.mode.state(), "configOptions": config_options(session)});
        if !load {
          result["sessionId"] = json!(sid);
        }
        self.reply(&editor, &result);
        self.send_held(sid);
        self.chain(sid, json!({"type": "get_commands"}), Then::Commands);
      }
      Then::Commands => self.update(sid, &translate::commands(data)),
      Then::Prompt => {
        let handled = data.get("disposition").and_then(Value::as_str) == Some("handled");
        if (!ok || handled)
          && let Some(turn) = session.turn.take()
        {
          let result = if ok { Ok("end_turn") } else { Err(error) };
          self.end_turn(sid, turn, result);
        }
      }
      Then::Compact => self.on_compact(sid, ok, data, error),
      // The levels depend on the model
      Then::SetModel { editor, value } => {
        session.model = value;
        let then = Then::Levels { editor, open: None };
        self.chain(sid, json!({"type": "get_available_thinking_levels"}), then);
      }
      Then::Options { editor } => {
        let result = json!({"configOptions": config_options(session)});
        self.reply(&editor, &result);
      }
      Then::Title { editor, title } => self.reply(&editor, &json!({"title": title})),
      Then::Steer { editor } => {
        let running = session.running();
        // A steer that lands after the turn ended would wait for the next prompt
        if !running {
          self.chain(sid, json!({"type": "clear_queue"}), Then::Ignore);
        }
        let outcome = if running { "injected" } else { "failed" };
        self.reply(&editor, &json!({"outcome": outcome}));
      }
      Then::Stats => {
        if let Some(update) = translate::usage(data) {
          self.update(sid, &update);
        }
      }
      Then::ChildState { .. }
      | Then::ChildPrompt { .. }
      | Then::ChildStats { .. }
      | Then::Ignore => {}
    }
  }

  /// Ends a `/compact` turn with its response: the sizes when it worked, else the error, or
  /// `cancelled` when the turn was cancelled first.
  fn on_compact(
    &mut self,
    sid: &str,
    ok: bool,
    data: &Value,
    error: &str,
  ) {
    let Some(session) = self.sessions.get_mut(sid) else {
      return;
    };
    let cancelled = std::mem::take(&mut session.cancelled);
    let Some(turn) = session.turn.take() else {
      return;
    };
    let result = match (ok, cancelled) {
      (_, true) => Ok("cancelled"),
      (true, false) => Ok("end_turn"),
      (false, false) => Err(error),
    };
    if ok {
      self.update(sid, &translate::compacted(data));
    }
    self.end_turn(sid, turn, result);
  }

  fn on_ui_request(
    &mut self,
    sid: &str,
    record: &Value,
  ) {
    let field = |key: &str| record.get(key).and_then(Value::as_str);
    let ui_id = record.get("id").unwrap_or(&Value::Null);
    if let Some(payload) = field("title")
      .and_then(|title| title.strip_prefix(SUBAGENT))
      .filter(|_| field("method") == Some("input"))
    {
      self.on_subagent(sid, ui_id, payload);
      return;
    }
    let tool_call = field("title")
      .and_then(|title| title.strip_prefix(PERMISSION))
      .filter(|_| field("method") == Some("select"));
    let Some(tool_call) = tool_call else {
      self.on_dialog(sid, record);
      return;
    };
    let Some(session) = self.sessions.get(sid) else {
      return;
    };
    let root = session.parent.clone().unwrap_or_else(|| sid.to_owned());
    let mode = self
      .sessions
      .get(&root)
      .map_or(session.mode, |root| root.mode);
    let always = self
      .sessions
      .get(&root)
      .map_or(&session.always, |root| &root.always);
    let tool = session.tools.get(tool_call);
    let name = tool.map_or_else(String::new, |t| t.name.clone());
    let inside = tool
      .and_then(|t| t.call.pointer("/rawInput/path"))
      .and_then(Value::as_str)
      .is_none_or(|path| permission::inside(path, &session.cwd, &session.directories));
    if let Some(allow) = permission::decide(mode, &name, inside, always) {
      self.send_pi(sid, &permission_response(ui_id, allow));
      return;
    }
    let mut call = tool.map_or_else(|| json!({"toolCallId": tool_call}), |t| t.call.clone());
    if let Some(call) = call.as_object_mut() {
      call.remove("sessionUpdate");
    }
    let params = json!({"sessionId": sid, "toolCall": call, "options": permission::options()});
    self.request(
      sid,
      ui_id,
      Kind::Permission { tool: name },
      "session/request_permission",
      &params,
    );
  }

  fn choose_child(
    &mut self,
    sid: &str,
    session_id: Option<&str>,
    title: Option<&str>,
    task: &str,
  ) -> Result<String, &'static str> {
    if self.running_children(sid).len() >= MAX_CHILDREN {
      return Err("too many running subagents");
    }
    if let Some(wanted) = session_id {
      let Some(child) = self
        .sessions
        .get(wanted)
        .filter(|session| session.parent.as_deref() == Some(sid))
      else {
        return Err("unknown subagent session");
      };
      if child.work.is_some() {
        return Err("that subagent is already running");
      }
      return Ok(wanted.to_owned());
    }
    let n = self
      .sessions
      .get(sid)
      .map_or(0, |session| session.next_child)
      .saturating_add(1);
    if let Some(parent) = self.sessions.get_mut(sid) {
      parent.next_child = n;
    }
    let child = session::child_id(sid, n);
    let name = child_name(title, task);
    let Some(parent) = self.sessions.get(sid) else {
      return Err("unknown session");
    };
    let child_session = Session::child(parent, sid, Some(name));
    self.sessions.insert(child.clone(), child_session);
    Ok(child)
  }

  fn prepare_child(
    &mut self,
    sid: &str,
    child: &str,
    ui_id: &Value,
    task: &str,
  ) {
    let Some(parent) = self.sessions.get(sid) else {
      return;
    };
    let model = parent.model.clone();
    let thought = parent.thought.clone();
    if let Some(session) = self.sessions.get_mut(child) {
      session.work = Some(session::Work {
        parent: sid.to_owned(),
        ui_id: ui_id.clone(),
        task: task.to_owned(),
      });
      session.model = model;
      session.thought = thought;
    }
  }

  fn on_subagent(
    &mut self,
    sid: &str,
    ui_id: &Value,
    payload: &str,
  ) {
    let refuse = |this: &mut Agent<W>, message: &str| {
      this.send_pi(
        sid,
        &subagent_response(ui_id, &json!({"ok": false, "error": message})),
      );
    };
    let Some(dialog) = SubagentDialog::parse(payload) else {
      refuse(self, "invalid subagent request");
      return;
    };
    if !self.subagents
      || self
        .sessions
        .get(sid)
        .is_none_or(|session| session.parent.is_some())
    {
      refuse(self, "subagents are not supported");
      return;
    }
    let child = match self.choose_child(
      sid,
      dialog.session.as_deref(),
      dialog.title.as_deref(),
      &dialog.task,
    ) {
      Ok(child) => child,
      Err(message) => {
        refuse(self, message);
        return;
      }
    };
    let title = dialog.title.clone().or_else(|| {
      self
        .sessions
        .get(&child)
        .and_then(|session| session.name.as_deref())
        .map(|name| name.strip_prefix("subagent: ").unwrap_or(name).to_owned())
    });
    self.update(
      sid,
      &translate::subagent_update(
        &child,
        title.as_deref(),
        dialog.description.as_deref(),
        true,
      ),
    );
    self.prepare_child(sid, &child, ui_id, &dialog.task);
    let referenced = self
      .sessions
      .get_mut(sid)
      .and_then(|parent| parent.tools.get_mut(&dialog.tool_call))
      .map(|tool| {
        tool.session = Some(child.clone());
        tool.call.clone()
      });
    if let Some(mut call) = referenced {
      call["sessionUpdate"] = json!("tool_call_update");
      translate::with_session_ref(&mut call, Some(&child));
      self.update(sid, &call);
    }
    if let Err(e) = self.ensure_running(&child) {
      self.fail_subagent(&child, &format!("{e:#}"));
      return;
    }
    self.chain(
      &child,
      json!({"type": "get_state"}),
      Then::ChildState {
        child: child.clone(),
      },
    );
  }

  /// A dialog of the user's other extensions: a form in the editor when it shows them,
  /// otherwise cancelled so pi goes on.
  fn on_dialog(
    &mut self,
    sid: &str,
    record: &Value,
  ) {
    let ui_id = record.get("id").unwrap_or(&Value::Null);
    let Some(params) = translate::elicitation(sid, record) else {
      return;
    };
    let method = record
      .get("method")
      .and_then(Value::as_str)
      .unwrap_or_default();
    if self.elicitation {
      let kind = Kind::Elicitation {
        method: method.to_owned(),
      };
      self.request(sid, ui_id, kind, "elicitation/create", &params);
    } else {
      self.send_pi(sid, &translate::elicitation_answer(ui_id, method, None));
    }
  }

  fn request(
    &mut self,
    sid: &str,
    ui_id: &Value,
    kind: Kind,
    method: &str,
    params: &Value,
  ) {
    self.next_id += 1;
    let id = self.next_id;
    let request = Request {
      session: sid.to_owned(),
      ui_id: ui_id.clone(),
      kind,
    };
    self.requests.insert(id, request);
    self.write(&rpc::request(id, method, params));
  }

  fn on_answer(
    &mut self,
    id: &Value,
    result: Option<&Value>,
  ) {
    let Some(request) = id.as_u64().and_then(|id| self.requests.remove(&id)) else {
      return;
    };
    let response = match request.kind {
      Kind::Permission { tool } => {
        let (allow, always) = permission::answer(result);
        if always {
          let root = self
            .sessions
            .get(&request.session)
            .and_then(|s| s.parent.clone())
            .unwrap_or_else(|| request.session.clone());
          if let Some(session) = self.sessions.get_mut(&root) {
            session.always.insert(tool, allow);
          }
        }
        permission_response(&request.ui_id, allow)
      }
      Kind::Elicitation { method } => {
        translate::elicitation_answer(&request.ui_id, &method, result)
      }
    };
    self.send_pi(&request.session, &response);
  }

  fn send_pi(
    &mut self,
    sid: &str,
    command: &Value,
  ) {
    if let Some(session) = self.sessions.get_mut(sid)
      && let Err(e) = session.send(command)
    {
      eprintln!("pi acp: {e:#}");
    }
  }
}

fn initialize(params: &Value) -> Value {
  let client = params.get("clientCapabilities");
  let terminal = client.and_then(|c| c.pointer("/auth/terminal")) == Some(&Value::Bool(true));
  let terminal_meta =
    client.and_then(|c| c.pointer("/_meta/terminal-auth")) == Some(&Value::Bool(true));
  let mut auth_methods = Vec::new();
  if terminal || terminal_meta {
    let mut method = json!({
      "id": "pi-login",
      "name": "Log in with pi",
      "description": "Opens pi: run /login, then quit pi",
    });
    if terminal {
      method["type"] = json!("terminal");
      method["args"] = json!(["--login"]);
    }
    if terminal_meta && let Ok(exe) = std::env::current_exe() {
      let args: Vec<String> = std::env::args()
        .skip(1)
        .chain(["--login".to_owned()])
        .collect();
      method["_meta"] =
        json!({"terminal-auth": {"command": exe, "args": args, "label": "pi login"}});
    }
    auth_methods.push(method);
  }
  json!({
    "protocolVersion": 1,
    "agentCapabilities": {
      "loadSession": true,
      "promptCapabilities": {"image": true, "audio": false, "embeddedContext": true},
      "mcpCapabilities": {"http": true, "sse": false},
      "sessionCapabilities": {
        "close": {},
        "list": {},
        "delete": {},
        "resume": {},
        "fork": {},
        "title": {},
        "additionalDirectories": {},
      },
    },
    "authMethods": auth_methods,
    "agentInfo": {"name": "pi", "version": env!("CARGO_PKG_VERSION")},
    "_meta": {"steering": {"supported": true}},
  })
}

#[cfg(test)]
mod tests {
  #[cfg(unix)]
  use std::path::Path;
  #[cfg(unix)]
  use std::process::Command;
  #[cfg(unix)]
  use std::time::Duration;

  use super::*;

  #[test]
  fn keeps_children_to_their_parent() {
    assert!(restricted_method("session/prompt"));
    assert!(restricted_method("session/close"));
    assert!(!restricted_method("session/cancel"));
    assert!(!restricted_method("session/list"));
    assert_eq!(child_name(Some(" Scout\n "), "task"), "subagent: Scout");
    assert_eq!(child_name(None, "look  around"), "subagent: look around");
  }

  #[test]
  fn offers_terminal_login_only_when_supported() {
    let plain = initialize(&json!({"protocolVersion": 1, "clientCapabilities": {}}));
    assert_eq!(plain["authMethods"], json!([]));
    assert_eq!(plain["agentCapabilities"]["loadSession"], true);

    let terminal = initialize(&json!({"clientCapabilities": {"auth": {"terminal": true}}}));
    assert_eq!(terminal["authMethods"][0]["type"], "terminal");
    assert_eq!(terminal["authMethods"][0]["args"], json!(["--login"]));

    let meta = initialize(&json!({"clientCapabilities": {"_meta": {"terminal-auth": true}}}));
    assert!(meta["authMethods"][0]["_meta"]["terminal-auth"]["command"].is_string());
    assert_eq!(meta["authMethods"][0].get("type"), None);
  }

  fn test_agent() -> (Agent<Vec<u8>>, mpsc::Receiver<Event>) {
    let (events, inbox) = mpsc::channel();
    let agent = Agent {
      lib_dir: PathBuf::new(),
      events,
      out: Vec::new(),
      out_error: None,
      sessions: HashMap::new(),
      pi_pending: HashMap::new(),
      requests: HashMap::new(),
      next_id: 0,
      elicitation: false,
      subagents: false,
    };
    (agent, inbox)
  }

  fn sent(agent: &Agent<Vec<u8>>) -> anyhow::Result<Vec<Value>> {
    String::from_utf8_lossy(&agent.out)
      .lines()
      .map(|line| serde_json::from_str(line).map_err(anyhow::Error::from))
      .collect()
  }

  fn running_tool() -> Tool {
    Tool {
      call: json!({"toolCallId": "call"}),
      name: "bash".to_owned(),
      diffs: Vec::new(),
      session: None,
    }
  }

  #[test]
  fn failed_tools_are_reported_before_the_prompt_error() -> anyhow::Result<()> {
    let (mut agent, _inbox) = test_agent();
    let mut session = Session::new(PathBuf::new(), Vec::new(), None, None, false);
    session.generation = 7;
    session.turn = Some(Turn {
      editor: Some(json!(3)),
      compacting: false,
    });
    session.tools.insert("call".to_owned(), running_tool());
    agent.sessions.insert("root".to_owned(), session);

    agent.on_pi_exited("root", 7);

    let messages = sent(&agent)?;
    let failed = messages
      .iter()
      .position(|m| m["params"]["update"]["status"] == "failed")
      .context("no failed tool update")?;
    assert_eq!(messages[failed]["params"]["sessionId"], "root");
    assert_eq!(messages[failed]["params"]["update"]["toolCallId"], "call");
    let reply = messages
      .iter()
      .position(|m| m["id"] == 3 && m.get("error").is_some())
      .context("no error reply to the prompt")?;
    assert!(failed < reply);
    Ok(())
  }

  #[test]
  fn failed_tools_of_a_stopped_subagent_are_reported_before_its_idle_state() -> anyhow::Result<()> {
    let (mut agent, _inbox) = test_agent();
    let parent = Session::new(PathBuf::new(), Vec::new(), None, None, true);
    let mut child = Session::child(&parent, "root", None);
    child.work = Some(session::Work {
      parent: "root".to_owned(),
      ui_id: json!(9),
      task: "task".to_owned(),
    });
    child.tools.insert("call".to_owned(), running_tool());
    agent.sessions.insert("root".to_owned(), parent);
    agent.sessions.insert("root.sub1".to_owned(), child);

    agent.fail_subagent("root.sub1", "stopped");

    let messages = sent(&agent)?;
    let failed = messages
      .iter()
      .position(|m| m["params"]["update"]["status"] == "failed")
      .context("no failed tool update")?;
    assert_eq!(messages[failed]["params"]["sessionId"], "root.sub1");
    let idle = messages
      .iter()
      .position(|m| m["params"]["update"]["sessionUpdate"] == "subagent_update")
      .context("no idle state")?;
    assert_eq!(messages[idle]["params"]["sessionId"], "root");
    assert!(failed < idle);
    Ok(())
  }

  #[cfg(unix)]
  fn running_pi(
    agent: &mut Agent<Vec<u8>>,
    sid: &str,
  ) -> anyhow::Result<()> {
    let mut cmd = Command::new("sh");
    cmd.args(["-c", "cat"]);
    let mut session = Session::new(std::env::temp_dir(), Vec::new(), None, None, false);
    session.spawn(cmd, sid, Path::new("extension"), 1, &agent.events)?;
    session.held = None;
    agent.sessions.insert(sid.to_owned(), session);
    Ok(())
  }

  #[cfg(unix)]
  fn status_notice(text: &str) -> Value {
    json!({"type": "extension_ui_request", "id": "u", "method": "notify", "message": text})
  }

  #[cfg(unix)]
  #[test]
  fn status_waits_for_the_reply_that_opens_the_session() -> anyhow::Result<()> {
    let (mut agent, _inbox) = test_agent();
    running_pi(&mut agent, "root")?;
    let opening = agent.sessions.get_mut("root").context("no session")?;
    opening.held = Some(Vec::new());
    agent.pi_pending.insert(
      "pb-state".to_owned(),
      (
        "root".to_owned(),
        Then::State {
          editor: json!(4),
          load: false,
        },
      ),
    );

    agent.on_pi("root", &status_notice("first"));
    assert_eq!(sent(&agent)?, Vec::<Value>::new());
    agent.on_pi(
      "root",
      &json!({"type": "response", "id": "pb-state", "success": true, "data": {}}),
    );
    agent.on_pi("root", &status_notice("second"));

    let messages = sent(&agent)?;
    let reply = messages
      .iter()
      .position(|m| m["id"] == 4)
      .context("no reply to the opening request")?;
    let text = |text: &str| {
      messages
        .iter()
        .position(|m| m["params"]["update"]["content"]["text"] == json!(text))
    };
    let first = text("\n\nfirst\n\n").context("first was not sent")?;
    let second = text("\n\nsecond\n\n").context("second was not sent")?;
    assert!(reply < first && first < second);
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn a_loaded_custom_message_is_shown_once() -> anyhow::Result<()> {
    for replay in [true, false] {
      let (mut agent, _inbox) = test_agent();
      running_pi(&mut agent, "root")?;
      agent.sessions.get_mut("root").context("no session")?.held = Some(Vec::new());
      agent.on_pi(
        "root",
        &json!({"type": "message_end", "message": {"role": "custom", "display": true, "content": "note"}}),
      );
      agent.pi_pending.insert(
        "pb-messages".to_owned(),
        (
          "root".to_owned(),
          Then::Replay {
            editor: json!(5),
            replay,
          },
        ),
      );
      agent.on_pi(
        "root",
        &json!({"type": "response", "id": "pb-messages", "success": true, "data": {"messages": [
          {"role": "custom", "display": true, "content": "note"},
        ]}}),
      );
      agent.pi_pending.insert(
        "pb-state".to_owned(),
        (
          "root".to_owned(),
          Then::State {
            editor: json!(6),
            load: true,
          },
        ),
      );
      agent.on_pi(
        "root",
        &json!({"type": "response", "id": "pb-state", "success": true, "data": {}}),
      );

      let shown = sent(&agent)?
        .iter()
        .filter(|m| m["params"]["update"]["content"]["text"] == "\n\nnote\n\n")
        .count();
      assert_eq!(shown, 1, "replay: {replay}");
    }
    Ok(())
  }

  #[cfg(unix)]
  fn next_record(inbox: &mpsc::Receiver<Event>) -> anyhow::Result<Value> {
    match inbox.recv_timeout(Duration::from_secs(5))? {
      Event::Pi(_, _, record) => Ok(record),
      _ => anyhow::bail!("expected a record from pi"),
    }
  }

  #[cfg(unix)]
  #[test]
  fn cancel_clears_the_queue_before_aborting() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.cancel("root");
    agent.sessions.get_mut("root").context("no session")?.turn = Some(Turn {
      editor: Some(json!(1)),
      compacting: false,
    });
    agent.cancel("root");
    agent.send_pi("root", &json!({"type": "end"}));

    assert_eq!(next_record(&inbox)?["type"], "clear_queue");
    assert_eq!(next_record(&inbox)?["type"], "abort");
    assert_eq!(next_record(&inbox)?["type"], "end");
    Ok(())
  }

  fn reply_to(
    agent: &Agent<Vec<u8>>,
    id: u64,
  ) -> anyhow::Result<Value> {
    sent(agent)?
      .into_iter()
      .find(|m| m["id"] == id)
      .context("no reply to the request")
  }

  #[cfg(unix)]
  fn steer_request(
    id: u64,
    text: &str,
  ) -> Value {
    json!({"id": id, "method": "_session/steering", "params": {"sessionId": "root", "prompt": [{"type": "text", "text": text}]}})
  }

  #[cfg(unix)]
  fn prompt_request(
    id: u64,
    text: &str,
  ) -> Value {
    json!({"id": id, "method": "session/prompt", "params": {"sessionId": "root", "prompt": [{"type": "text", "text": text}]}})
  }

  #[cfg(unix)]
  #[test]
  fn idle_steering_starts_a_turn_that_settles_silently() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&steer_request(5, "hi"));
    let prompt = next_record(&inbox)?;
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["message"], "hi");
    assert_eq!(prompt["streamingBehavior"], "steer");
    assert_eq!(
      reply_to(&agent, 5)?["result"],
      json!({"outcome": "startedNewTurn", "detached": true})
    );

    agent.on_editor(&prompt_request(6, "again"));
    assert!(reply_to(&agent, 6)?.get("error").is_some());

    let replies = sent(&agent)?.len();
    agent.on_pi("root", &json!({"type": "agent_settled"}));
    assert_eq!(sent(&agent)?.len(), replies);
    assert_eq!(next_record(&inbox)?["type"], "get_session_stats");

    agent.on_editor(&prompt_request(7, "next"));
    let next = next_record(&inbox)?;
    assert_eq!(next["type"], "prompt");
    assert!(next.get("streamingBehavior").is_none());
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn steering_a_running_turn_reports_the_outcome() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&prompt_request(1, "go"));
    assert_eq!(next_record(&inbox)?["type"], "prompt");

    agent.on_editor(&steer_request(2, "more"));
    let steer = next_record(&inbox)?;
    assert_eq!(steer["type"], "steer");
    assert_eq!(steer["message"], "more");
    agent.on_pi(
      "root",
      &json!({"type": "response", "id": steer["id"], "success": true}),
    );
    assert_eq!(reply_to(&agent, 2)?["result"]["outcome"], "injected");

    agent.on_editor(&steer_request(3, "refused"));
    let refused = next_record(&inbox)?;
    agent.on_pi(
      "root",
      &json!({"type": "response", "id": refused["id"], "success": false, "error": "nope"}),
    );
    assert_eq!(reply_to(&agent, 3)?["result"]["outcome"], "failed");
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn steer_answered_after_the_turn_ended_is_cleared() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&prompt_request(1, "go"));
    assert_eq!(next_record(&inbox)?["type"], "prompt");
    agent.on_editor(&steer_request(2, "late"));
    let steer = next_record(&inbox)?;
    agent.on_pi("root", &json!({"type": "agent_settled"}));
    assert!(reply_to(&agent, 1)?.get("result").is_some());
    assert_eq!(next_record(&inbox)?["type"], "get_session_stats");

    agent.on_pi(
      "root",
      &json!({"type": "response", "id": steer["id"], "success": true}),
    );
    assert_eq!(reply_to(&agent, 2)?["result"]["outcome"], "failed");
    assert_eq!(next_record(&inbox)?["type"], "clear_queue");
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn steering_that_cannot_start_a_turn_is_refused_or_reported() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;
    let marker = |agent: &mut Agent<Vec<u8>>| agent.send_pi("root", &json!({"type": "marker"}));

    let mut prompt_required = steer_request(1, "hi");
    prompt_required["params"]["_meta"] = json!({"steering": {"idleBehavior": "promptRequired"}});
    agent.on_editor(&prompt_required);
    let reply = reply_to(&agent, 1)?;
    assert_eq!(reply["result"]["outcome"], "promptRequired");
    assert_eq!(reply["result"]["reason"], "noRunningTurn");
    marker(&mut agent);
    assert_eq!(next_record(&inbox)?["type"], "marker");

    agent.on_editor(&json!({"id": 2, "method": "_session/steering", "params": {"sessionId": "nope", "prompt": []}}));
    assert!(reply_to(&agent, 2)?.get("error").is_some());

    let turn = Turn {
      editor: Some(json!(3)),
      compacting: false,
    };
    let session = agent.sessions.get_mut("root").context("no session")?;
    session.turn = Some(turn);
    session.cancelled = true;
    agent.on_editor(&steer_request(4, "cancelled"));
    assert_eq!(reply_to(&agent, 4)?["result"]["outcome"], "failed");
    marker(&mut agent);
    assert_eq!(next_record(&inbox)?["type"], "marker");
    Ok(())
  }

  #[test]
  fn steering_an_idle_subagent_fails() -> anyhow::Result<()> {
    let (mut agent, _inbox) = test_agent();
    let parent = Session::new(PathBuf::new(), Vec::new(), None, None, true);
    let child = Session::child(&parent, "root", None);
    agent.sessions.insert("root".to_owned(), parent);
    agent.sessions.insert("root.sub1".to_owned(), child);

    agent.on_editor(&json!({"id": 1, "method": "_session/steering", "params": {"sessionId": "root.sub1", "prompt": []}}));
    assert_eq!(reply_to(&agent, 1)?["result"]["outcome"], "failed");
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn a_rejected_turn_without_a_request_shows_its_error() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&steer_request(1, "hi"));
    let prompt = next_record(&inbox)?;
    agent.on_pi(
      "root",
      &json!({"type": "response", "id": prompt["id"], "success": false, "error": "boom"}),
    );
    let chunk = sent(&agent)?
      .into_iter()
      .find(|m| m["params"]["update"]["content"]["text"] == "Error: boom")
      .context("no error chunk")?;
    assert_eq!(chunk["params"]["sessionId"], "root");
    assert_eq!(
      chunk["params"]["update"]["sessionUpdate"],
      "agent_message_chunk"
    );
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn compact_holds_the_turn_until_its_response() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&prompt_request(1, "/compact  focus on tests"));
    let compact = next_record(&inbox)?;
    assert_eq!(compact["type"], "compact");
    assert_eq!(compact["customInstructions"], "focus on tests");

    agent.on_editor(&prompt_request(2, "again"));
    assert!(reply_to(&agent, 2)?.get("error").is_some());
    agent.on_editor(&steer_request(3, "more"));
    assert_eq!(reply_to(&agent, 3)?["result"]["outcome"], "failed");

    agent.on_pi("root", &json!({"type": "agent_settled"}));
    assert!(sent(&agent)?.iter().all(|m| m["id"] != 1));

    agent.on_pi(
      "root",
      &json!({"type": "response", "id": compact["id"], "command": "compact", "success": true, "data": {"tokensBefore": 150_000, "estimatedTokensAfter": 32_000}}),
    );
    let messages = sent(&agent)?;
    let shown = messages
      .iter()
      .position(|m| {
        m["params"]["update"]["content"]["text"]
          == "\n\nContext compacted from 150000 to about 32000 tokens.\n\n"
      })
      .context("no status text")?;
    let reply = messages
      .iter()
      .position(|m| m["id"] == 1)
      .context("no reply to the compact")?;
    assert!(shown < reply);
    assert_eq!(messages[reply]["result"]["stopReason"], "end_turn");
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn failed_compact_replies_the_error_or_cancelled() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&prompt_request(1, "/compact"));
    let compact = next_record(&inbox)?;
    agent.on_pi(
      "root",
      &json!({"type": "response", "id": compact["id"], "success": false, "error": "Nothing to compact (session too small)"}),
    );
    assert_eq!(
      reply_to(&agent, 1)?["error"]["message"],
      "Nothing to compact (session too small)"
    );

    agent.on_editor(&prompt_request(2, "/compact"));
    let compact = next_record(&inbox)?;
    agent.cancel("root");
    agent.on_pi(
      "root",
      &json!({"type": "response", "id": compact["id"], "success": false, "error": "aborted"}),
    );
    assert_eq!(reply_to(&agent, 2)?["result"]["stopReason"], "cancelled");
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn compact_with_an_image_is_a_prompt() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(
      &json!({"id": 1, "method": "session/prompt", "params": {"sessionId": "root", "prompt": [
        {"type": "text", "text": "/compact"},
        {"type": "image", "data": "AAA", "mimeType": "image/png"},
      ]}}),
    );
    let prompt = next_record(&inbox)?;
    assert_eq!(prompt["type"], "prompt");
    assert_eq!(prompt["message"], "/compact");
    assert!(prompt.get("streamingBehavior").is_none());
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn steering_can_start_a_compaction_whose_error_is_shown() -> anyhow::Result<()> {
    let (mut agent, inbox) = test_agent();
    running_pi(&mut agent, "root")?;

    agent.on_editor(&steer_request(1, "/compact"));
    let compact = next_record(&inbox)?;
    assert_eq!(compact["type"], "compact");
    assert!(compact.get("customInstructions").is_none());
    assert_eq!(
      reply_to(&agent, 1)?["result"],
      json!({"outcome": "startedNewTurn", "detached": true})
    );

    agent.on_pi(
      "root",
      &json!({"type": "response", "id": compact["id"], "success": false, "error": "boom"}),
    );
    let shown = sent(&agent)?
      .iter()
      .any(|m| m["params"]["update"]["content"]["text"] == "Error: boom");
    assert!(shown);
    Ok(())
  }
}
