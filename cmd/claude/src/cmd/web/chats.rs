use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::path::PathBuf;
use std::process::Child;
use std::process::ChildStderr;
use std::process::ChildStdin;
use std::process::ChildStdout;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::mpsc;
use std::sync::mpsc::Receiver;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use platform_rpc as rpc;
use platform_subagent_mcp::stop_child;
use serde_json::Value;
use serde_json::json;
use uuid::Uuid;

use super::history;

/// Also shows that the browser is gone.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// Collects the parts of an answer, which otherwise arrive one by one.
const COLLECT: Duration = Duration::from_millis(30);
const STDERR_WAIT: Duration = Duration::from_millis(300);
const STDERR_LINES: usize = 20;

/// The chats, each with a Claude Code process, and everything those wrote. The page builds what
/// it shows from that, so it gets all of it when it is opened.
pub struct Chats {
  claude: PathBuf,
  cwd: PathBuf,
  history: anyhow::Result<PathBuf>,
  state: Mutex<State>,
  changed: Condvar,
}

/// What the order of the chats is logged for, in the place of a chat.
const ORDER: &str = "";

#[derive(Default)]
struct State {
  /// In the order of their tabs.
  chats: Vec<Chat>,
  /// Removed messages leave a gap, as the browsers count them.
  log: Vec<Option<Entry>>,
}

struct Entry {
  chat: String,
  json: String,
}

struct Chat {
  /// Also the id of its conversation in Claude Code.
  id: String,
  process: Option<Process>,
  /// The stored conversation that Claude Code continues, which is another one for a fork without
  /// a prompt.
  from: Option<Source>,
  /// The model that was chosen on the page.
  model: Option<String>,
  branch: Option<String>,
  /// Where the log has the parts of the message that is being written.
  parts: Vec<usize>,
}

#[derive(Clone)]
struct Source {
  id: String,
  /// The last record that a fork copies, if not all.
  until: Option<String>,
}

impl Source {
  fn whole(id: &str) -> Source {
    Source {
      id: id.to_owned(),
      until: None,
    }
  }
}

struct Process {
  child: Child,
  input: Sender<Value>,
}

impl Process {
  fn stop(self) {
    let Process { mut child, input } = self;
    drop(input);
    stop_child(&mut child);
  }
}

impl Chats {
  pub fn new(
    claude: PathBuf,
    cwd: PathBuf,
    history: anyhow::Result<PathBuf>,
  ) -> Arc<Chats> {
    Arc::new(Chats {
      claude,
      cwd,
      history,
      state: Mutex::default(),
      changed: Condvar::new(),
    })
  }

  fn lock(&self) -> anyhow::Result<MutexGuard<'_, State>> {
    self
      .state
      .lock()
      .map_err(|_| anyhow::anyhow!("another request failed while it changed the chats"))
  }

  fn history(&self) -> anyhow::Result<&PathBuf> {
    self
      .history
      .as_ref()
      .map_err(|error| anyhow::anyhow!("{error:#}"))
  }

  /// The conversations of the folder, also those that are open.
  pub fn past(&self) -> anyhow::Result<Vec<Value>> {
    history::conversations(self.history()?)
  }

  /// Starts a new chat, in the place of the chat `replaces` if there is one. Returns its id.
  pub fn create(
    self: &Arc<Self>,
    replaces: Option<&str>,
  ) -> anyhow::Result<String> {
    let id = Uuid::new_v4().to_string();
    self.open(&id, None, None, Vec::new(), replaces)?;
    Ok(id)
  }

  /// Opens an older conversation in the place of the chat `replaces`, unless it is open. Returns
  /// whether it exists.
  pub fn resume(
    self: &Arc<Self>,
    id: &str,
    replaces: Option<&str>,
  ) -> anyhow::Result<bool> {
    if self.lock()?.chats.iter().any(|chat| chat.id == id) {
      return Ok(true);
    }
    let Some(path) = history::conversation(self.history()?, id) else {
      return Ok(false);
    };
    let messages = history::messages(&path, None)?;
    self.open(id, Some(Source::whole(id)), None, messages, replaces)?;
    Ok(true)
  }

  /// Starts a new chat with a copy of the conversation of another one, up to the prompt `before`
  /// if there is one. Returns its id.
  pub fn fork(
    self: &Arc<Self>,
    id: &str,
    before: Option<&str>,
  ) -> anyhow::Result<String> {
    let (model, from) = {
      let mut state = self.lock()?;
      let chat = state.chat(id)?;
      (chat.model.clone(), chat.from.clone())
    };
    let stored = from.and_then(|from| {
      let path = history::conversation(self.history.as_ref().ok()?, &from.id)?;
      Some((from, path))
    });
    let (mut from, path) = stored.context("Claude Code has not stored this chat")?;
    let fork = Uuid::new_v4().to_string();
    if let Some(prompt) = before {
      from.until = history::before(&path, prompt)?;
      if from.until.is_none() {
        self.open(&fork, None, model, Vec::new(), None)?;
        return Ok(fork);
      }
    }
    let messages = history::messages(&path, from.until.as_deref())?;
    self.open(&fork, Some(from), model, messages, None)?;
    Ok(fork)
  }

  fn open(
    self: &Arc<Self>,
    id: &str,
    from: Option<Source>,
    model: Option<String>,
    messages: Vec<(u64, Value)>,
    replaces: Option<&str>,
  ) -> anyhow::Result<()> {
    let branch = self.branch();
    let mut state = self.lock()?;
    // Another browser window can have been faster
    if state.chats.iter().any(|chat| chat.id == id) {
      return Ok(());
    }
    let place = replaces.and_then(|id| state.chats.iter().position(|chat| chat.id == id));
    let old = replaces.and_then(|id| state.remove(id));
    let started = json!({
      "type": "web",
      "subtype": "started",
      "replaces": replaces,
      "session": {
        "cwd": self.cwd.to_string_lossy(),
        "branch": branch,
        "forked": from.as_ref().is_some_and(|from| from.id != id),
      },
    });
    state.push(id, now(), &started)?;
    for (time, message) in messages {
      state.push(id, time, &message)?;
    }
    let mut chat = Chat {
      id: id.to_owned(),
      process: None,
      from,
      model,
      branch,
      parts: Vec::new(),
    };
    self.start(&mut state, &mut chat)?;
    let place = place.unwrap_or(state.chats.len());
    state.chats.insert(place, chat);
    state.push_order()?;
    drop(state);
    self.changed.notify_all();
    if let Some(process) = old.and_then(|chat| chat.process) {
      process.stop();
    }
    Ok(())
  }

  /// Moves the tab of a chat to before that of another one, or to the end.
  pub fn reorder(
    &self,
    id: &str,
    before: Option<&str>,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    let position = |state: &State, id: &str| state.chats.iter().position(|chat| chat.id == id);
    let from = position(&state, id).context("this chat is closed")?;
    let chat = state.chats.remove(from);
    // The other one can have been closed in another browser window
    let to = before.and_then(|before| position(&state, before));
    let to = to.unwrap_or(state.chats.len());
    state.chats.insert(to, chat);
    state.push_order()?;
    drop(state);
    self.changed.notify_all();
    Ok(())
  }

  /// Stops a chat and the commands it runs.
  pub fn close(
    &self,
    id: &str,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    let Some(chat) = state.remove(id) else {
      return Ok(());
    };
    state.push(id, now(), &json!({"type": "web", "subtype": "closed"}))?;
    drop(state);
    self.changed.notify_all();
    if let Some(process) = chat.process {
      process.stop();
    }
    Ok(())
  }

  /// Stops all chats.
  pub fn stop(&self) -> anyhow::Result<()> {
    let chats = std::mem::take(&mut self.lock()?.chats);
    thread::scope(|scope| {
      for process in chats.into_iter().filter_map(|chat| chat.process) {
        scope.spawn(|| process.stop());
      }
    });
    Ok(())
  }

  /// Sends a prompt. Claude Code queues it if it is working.
  pub fn prompt(
    self: &Arc<Self>,
    id: &str,
    text: &str,
    files: &[Value],
  ) -> anyhow::Result<()> {
    let uuid = Uuid::new_v4().to_string();
    let files = files.iter().map(file).collect::<Result<Vec<_>, _>>()?;
    let mut content = files.clone();
    // The API refuses an empty text
    if !text.trim().is_empty() {
      content.push(json!({"type": "text", "text": text}));
    }
    let message = json!({
      "type": "user",
      "uuid": uuid,
      "message": {"role": "user", "content": if files.is_empty() { json!(text) } else { json!(content) }},
    });
    let shown =
      json!({"type": "web", "subtype": "prompt", "uuid": uuid, "text": text, "files": files});
    self.send(id, &shown, message)
  }

  pub fn set_model(
    self: &Arc<Self>,
    id: &str,
    model: &str,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    let chat = state.chat(id)?;
    chat.model = Some(model.to_owned());
    // Otherwise it starts with that model
    if let Some(process) = &chat.process {
      let request = control("model", &json!({"subtype": "set_model", "model": model}));
      return process.input.send(request).context("Claude Code has ended");
    }
    Ok(())
  }

  pub fn interrupt(
    &self,
    id: &str,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    if let Some(process) = &state.chat(id)?.process {
      let request = control("interrupt", &json!({"subtype": "interrupt"}));
      process
        .input
        .send(request)
        .context("Claude Code has ended")?;
    }
    Ok(())
  }

  /// Hides the tab of a subagent in all browsers, and stops the subagent if `stop` is set.
  pub fn close_subagent(
    &self,
    id: &str,
    task: &str,
    stop: bool,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    if let Some(process) = &state.chat(id)?.process
      && stop
    {
      let request = control("stop", &json!({"subtype": "stop_task", "task_id": task}));
      process
        .input
        .send(request)
        .context("Claude Code has ended")?;
    }
    let closed = json!({"type": "web", "subtype": "subagent_closed", "task": task});
    state.push(id, now(), &closed)?;
    drop(state);
    self.changed.notify_all();
    Ok(())
  }

  /// Shows the tab of a closed subagent again in all browsers.
  pub fn open_subagent(
    &self,
    id: &str,
    task: &str,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    state.chat(id)?;
    let opened = json!({"type": "web", "subtype": "subagent_opened", "task": task});
    state.push(id, now(), &opened)?;
    drop(state);
    self.changed.notify_all();
    Ok(())
  }

  /// Sends a message to Claude Code, which is started if it has ended.
  fn send(
    self: &Arc<Self>,
    id: &str,
    shown: &Value,
    message: Value,
  ) -> anyhow::Result<()> {
    let mut state = self.lock()?;
    let at = state
      .chats
      .iter()
      .position(|chat| chat.id == id)
      .context("this chat is closed")?;
    let mut chat = state.chats.remove(at);
    let sent = self.start(&mut state, &mut chat).and_then(|()| {
      state.push(id, now(), shown)?;
      let process = chat.process.as_ref().context("Claude Code didn't start")?;
      process.input.send(message).context("Claude Code has ended")
    });
    state.chats.insert(at, chat);
    drop(state);
    self.changed.notify_all();
    sent
  }

  /// Starts Claude Code for a chat, unless it runs.
  fn start(
    self: &Arc<Self>,
    state: &mut State,
    chat: &mut Chat,
  ) -> anyhow::Result<()> {
    if chat.process.is_some() {
      return Ok(());
    }
    let mut command = crate::claude_command(&self.claude);
    command
      .args([
        "-p",
        "--verbose",
        "--input-format=stream-json",
        "--output-format=stream-json",
        "--include-partial-messages",
        "--forward-subagent-text",
        "--thinking-display=summarized",
        "--prompt-suggestions=true",
        "--dangerously-skip-permissions",
      ])
      .current_dir(&self.cwd)
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped());
    if let Some(from) = &chat.from {
      command.args(["--resume", &from.id]);
      if let Some(until) = &from.until {
        command.args(["--resume-session-at", until]);
      }
    }
    if chat.from.as_ref().is_none_or(|from| from.id != chat.id) {
      if chat.from.is_some() {
        command.arg("--fork-session");
      }
      command.args(["--session-id", &chat.id]);
    }
    if let Some(model) = &chat.model {
      command.arg(format!("--model={model}"));
    }
    let mut child = match command.spawn() {
      Ok(child) => child,
      Err(error) => {
        let error = format!("Start {}: {error}", self.claude.display());
        return state.push(&chat.id, now(), &exited(&error));
      }
    };
    let (Some(stdin), Some(stdout), Some(stderr)) =
      (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
      stop_child(&mut child);
      anyhow::bail!("Claude Code started without pipes");
    };
    let (input, inputs) = mpsc::channel();
    let (errors, error_lines) = mpsc::channel();
    thread::spawn(move || write_input(stdin, &inputs));
    thread::spawn(move || read_errors(stderr, &errors));
    let (chats, id, pid) = (Arc::clone(self), chat.id.clone(), child.id());
    thread::spawn(move || {
      if let Err(error) = chats.read(&id, pid, stdout, &error_lines) {
        eprintln!("claude web: read from Claude Code: {error:#}");
      }
    });
    for (name, request) in [
      ("settings", json!({"subtype": "get_settings"})),
      ("initialize", json!({"subtype": "initialize"})),
    ] {
      input
        .send(control(name, &request))
        .context("Claude Code has ended")?;
    }
    chat.process = Some(Process { child, input });
    Ok(())
  }

  /// Adds what Claude Code writes to the chat until it ends.
  fn read(
    &self,
    id: &str,
    pid: u32,
    stdout: ChildStdout,
    errors: &Receiver<String>,
  ) -> anyhow::Result<()> {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    while let Some(line) = rpc::read_line(&mut reader, &mut buf)? {
      // Claude Code can also print plain text
      let Some(message) = rpc::parse(line).ok().and_then(trim) else {
        continue;
      };
      if !self.add(id, pid, &message)? {
        return Ok(());
      }
      if message["type"] == "result" {
        self.update_branch(id)?;
      }
    }

    let mut state = self.lock()?;
    // It can have been closed
    let Some(mut process) = state.running(id, pid).and_then(|chat| chat.process.take()) else {
      return Ok(());
    };
    drop(state);
    drop(process.input);
    let status = process.child.wait().context("wait for Claude Code")?;
    let mut lines = Vec::new();
    while let Ok(line) = errors.recv_timeout(STDERR_WAIT) {
      lines.push(line);
    }
    let last = lines.len().saturating_sub(STDERR_LINES);
    let mut error = format!("Claude Code ended ({status}). The next prompt starts it again.");
    for line in lines.iter().skip(last) {
      error.push('\n');
      error.push_str(line);
    }
    let mut state = self.lock()?;
    if state.chat(id).is_ok() {
      state.push(id, now(), &exited(&error))?;
    }
    drop(state);
    self.changed.notify_all();
    Ok(())
  }

  /// Adds a message to a chat, and returns whether the chat still has the process.
  fn add(
    &self,
    id: &str,
    pid: u32,
    message: &Value,
  ) -> anyhow::Result<bool> {
    let mut state = self.lock()?;
    let next = state.log.len();
    let Some(chat) = state.running(id, pid) else {
      return Ok(false);
    };
    if message["subtype"] == "init" {
      chat.from = Some(Source::whole(id));
    }
    let event = message["event"]["type"].as_str();
    // The whole message follows its parts, except for the number of its tokens
    let replaced = if event == Some("message_stop") || message["type"] == "result" {
      std::mem::take(&mut chat.parts)
    } else {
      if event.is_some_and(|event| event != "message_delta") {
        chat.parts.push(next);
      }
      Vec::new()
    };
    for at in replaced {
      if let Some(entry) = state.log.get_mut(at) {
        *entry = None;
      }
    }
    state.push(id, now(), message)?;
    drop(state);
    self.changed.notify_all();
    Ok(true)
  }

  fn update_branch(
    &self,
    id: &str,
  ) -> anyhow::Result<()> {
    let branch = self.branch();
    let mut state = self.lock()?;
    let Ok(chat) = state.chat(id) else {
      return Ok(());
    };
    if chat.branch != branch {
      let message = session(&json!({"branch": branch}));
      chat.branch = branch;
      state.push(id, now(), &message)?;
      drop(state);
      self.changed.notify_all();
    }
    Ok(())
  }

  /// The git branch of the folder. There is none outside of a repository or without git.
  fn branch(&self) -> Option<String> {
    let output = Command::new("git")
      .args(["branch", "--show-current"])
      .current_dir(&self.cwd)
      .output()
      .ok()?;
    let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!branch.is_empty()).then_some(branch)
  }

  /// Writes all messages as server-sent events, and then new ones until the browser is gone.
  pub fn write_events(
    &self,
    out: &mut dyn Write,
  ) -> io::Result<()> {
    let mut next = 0;
    loop {
      let messages = self.messages_from(&mut next).map_err(io::Error::other)?;
      if messages.is_empty() {
        out.write_all(b":\n\n")?;
      } else {
        write!(out, "data: [{messages}]\n\n")?;
      }
      out.flush()?;
      thread::sleep(COLLECT);
    }
  }

  /// The messages from `next` on, separated by commas. Waits for new ones, but not forever.
  fn messages_from(
    &self,
    next: &mut usize,
  ) -> anyhow::Result<String> {
    let (state, _) = self
      .changed
      .wait_timeout_while(self.lock()?, HEARTBEAT, |state| state.log.len() <= *next)
      .map_err(|_| anyhow::anyhow!("a request failed while it changed the chats"))?;
    let mut messages = String::new();
    for entry in state.log.iter().skip(*next).flatten() {
      if !messages.is_empty() {
        messages.push(',');
      }
      messages.push_str(&entry.json);
    }
    *next = state.log.len();
    Ok(messages)
  }
}

impl State {
  fn push(
    &mut self,
    chat: &str,
    time: u64,
    message: &Value,
  ) -> anyhow::Result<()> {
    let json = serde_json::to_string(&json!({"chat": chat, "time": time, "message": message}))?;
    self.log.push(Some(Entry {
      chat: chat.to_owned(),
      json,
    }));
    Ok(())
  }

  /// Logs the order of the chats in the place of the older one.
  fn push_order(&mut self) -> anyhow::Result<()> {
    for entry in &mut self.log {
      if entry.as_ref().is_some_and(|entry| entry.chat == ORDER) {
        *entry = None;
      }
    }
    let ids: Vec<&str> = self.chats.iter().map(|chat| chat.id.as_str()).collect();
    let order = json!({"type": "web", "subtype": "order", "chats": ids});
    self.push(ORDER, now(), &order)
  }

  fn chat(
    &mut self,
    id: &str,
  ) -> anyhow::Result<&mut Chat> {
    self
      .chats
      .iter_mut()
      .find(|chat| chat.id == id)
      .context("this chat is closed")
  }

  /// The chat, if this is still its process.
  fn running(
    &mut self,
    id: &str,
    pid: u32,
  ) -> Option<&mut Chat> {
    let chat = self.chat(id).ok()?;
    let process = chat.process.as_ref()?;
    (process.child.id() == pid).then_some(chat)
  }

  /// Removes a chat and its messages.
  fn remove(
    &mut self,
    id: &str,
  ) -> Option<Chat> {
    let at = self.chats.iter().position(|chat| chat.id == id)?;
    for entry in &mut self.log {
      if entry.as_ref().is_some_and(|entry| entry.chat == id) {
        *entry = None;
      }
    }
    Some(self.chats.remove(at))
  }
}

/// The block for a file from the browser: a text, or an image whose data starts as its type does.
fn file(block: &Value) -> anyhow::Result<Value> {
  let source = &block["source"];
  let kind = source["media_type"].as_str().unwrap_or_default();
  let data = source["data"].as_str().unwrap_or_default();
  if block["type"] == "document" {
    let title = block["title"].as_str().context("a file has no name")?;
    anyhow::ensure!(!data.trim().is_empty(), "{title} is empty");
    return Ok(json!({
      "type": "document",
      "title": title,
      "source": {"type": "text", "media_type": "text/plain", "data": data},
    }));
  }
  // The first bytes of each, in Base64
  let matches = match kind {
    "image/png" => data.starts_with("iVBORw0KGgo"),
    "image/jpeg" => data.starts_with("/9j/"),
    "image/gif" => data.starts_with("R0lGOD"),
    "image/webp" => data.starts_with("UklGR") && data.get(12..16) == Some("RUJQ"),
    _ => false,
  };
  let base64 = data
    .bytes()
    .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte));
  anyhow::ensure!(
    matches && base64,
    "the prompt has an image that isn't a PNG, JPEG, GIF or WebP"
  );
  Ok(json!({
    "type": "image",
    "source": {"type": "base64", "media_type": kind, "data": data},
  }))
}

/// A request to Claude Code. Its answer has the same id, so `name` tells what it is for.
fn control(
  name: &str,
  request: &Value,
) -> Value {
  json!({
    "type": "control_request",
    "request_id": format!("{name}:{}", Uuid::new_v4()),
    "request": request,
  })
}

fn exited(error: &str) -> Value {
  json!({"type": "web", "subtype": "exited", "error": error})
}

fn session(changed: &Value) -> Value {
  json!({"type": "web", "subtype": "session", "session": changed})
}

/// What the page needs of a message from Claude Code. The rest can be private, as settings are,
/// or large, as the whole of each edited file is.
pub fn trim(mut message: Value) -> Option<Value> {
  match message["type"].as_str()? {
    "assistant" | "stream_event" | "command_lifecycle" | "prompt_suggestion" => Some(message),
    "user" => {
      let result = &message["tool_use_result"];
      let trimmed = json!({
        "structuredPatch": result["structuredPatch"],
        // The report of a subagent, which the model gets with instructions around it
        "report": result["agentId"].as_str().map(|_| {
          let report = &result["content"];
          if report.is_null() { json!("Started in the background") } else { report.clone() }
        }),
      });
      message
        .as_object_mut()?
        .insert("tool_use_result".to_owned(), trimmed);
      Some(message)
    }
    "result" => Some(json!({
      "type": "result",
      "is_error": message["is_error"],
      "result": message["is_error"].as_bool()?.then_some(&message["result"]),
      "errors": message["errors"],
      "modelUsage": message["modelUsage"],
    })),
    "system" => match message["subtype"].as_str()? {
      "init" => Some(json!({"type": "system", "subtype": "init", "model": message["model"]})),
      "compact_boundary" | "task_started" | "task_progress" | "task_notification" => Some(message),
      _ => None,
    },
    "control_response" => trim_response(&message["response"]),
    _ => None,
  }
}

fn trim_response(response: &Value) -> Option<Value> {
  if response["subtype"] == "error" {
    return Some(json!({"type": "web", "subtype": "error", "error": response["error"]}));
  }
  let (name, _) = response["request_id"].as_str()?.split_once(':')?;
  let response = &response["response"];
  match name {
    "settings" => Some(session(&json!({"model": response["applied"]["model"]}))),
    "model" => Some(session(&json!({"model": response["model"]}))),
    "initialize" => {
      let mut commands = Vec::new();
      for command in response["commands"].as_array()? {
        let short = &command["menuDescription"];
        commands.push(json!({
          "name": command["name"],
          "description": if short.is_string() { short } else { &command["description"] },
        }));
      }
      let models = &response["models"];
      Some(session(&json!({"commands": commands, "models": models})))
    }
    _ => None,
  }
}

pub fn millis(time: SystemTime) -> u64 {
  let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
  u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

fn now() -> u64 {
  millis(SystemTime::now())
}

fn write_input(
  mut stdin: ChildStdin,
  messages: &Receiver<Value>,
) {
  for message in messages {
    // If it has ended, its status and stderr say why
    if rpc::write(&mut stdin, &message).is_err() {
      return;
    }
  }
}

/// Prints what Claude Code writes to stderr, and keeps it for the page.
fn read_errors(
  stderr: ChildStderr,
  lines: &Sender<String>,
) {
  let mut reader = BufReader::new(stderr);
  let mut line = Vec::new();
  while reader
    .read_until(b'\n', &mut line)
    .is_ok_and(|read| read > 0)
  {
    let text = String::from_utf8_lossy(&line).trim_end().to_owned();
    eprintln!("{text}");
    if lines.send(text).is_err() {
      return;
    }
    line.clear();
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn hides_what_the_page_does_not_need() {
    let account = json!({"response": {"subtype": "success", "request_id": "initialize:1", "response": {
      "account": {"email": "private"},
      "commands": [
        {"name": "a", "description": "long", "menuDescription": "short"},
        {"name": "b", "description": "only"},
      ],
      "models": [{"value": "opus"}],
    }}, "type": "control_response"});
    assert_eq!(
      trim(account),
      Some(session(&json!({
        "commands": [{"name": "a", "description": "short"}, {"name": "b", "description": "only"}],
        "models": [{"value": "opus"}],
      })))
    );
    let settings = json!({"response": {"subtype": "success", "request_id": "settings:1", "response": {
      "effective": {"env": {"KEY": "private"}},
      "applied": {"model": "m"},
    }}, "type": "control_response"});
    assert_eq!(trim(settings), Some(session(&json!({"model": "m"}))));
    let edit = json!({"type": "user", "message": {}, "tool_use_result": {
      "originalFile": "large",
      "structuredPatch": [1],
    }});
    assert_eq!(
      trim(edit),
      Some(json!({"type": "user", "message": {}, "tool_use_result": {
        "structuredPatch": [1],
        "report": null,
      }}))
    );
    assert_eq!(trim(json!({"type": "rate_limit_event"})), None);
  }

  #[test]
  fn takes_only_images_and_texts() {
    let check = |kind: &str, data: &str| {
      file(&json!({"type": "image", "source": {"media_type": kind, "data": data}})).is_ok()
    };
    for (kind, data) in [
      ("image/png", "iVBORw0KGgoAAAA="),
      ("image/jpeg", "/9j/4AAQ"),
      ("image/gif", "R0lGODlh"),
      ("image/webp", "UklGRgAAAABXRUJQVlA4"),
    ] {
      assert!(check(kind, data), "{kind}");
      assert!(!check("image/svg+xml", data), "{kind}");
      assert!(!check(kind, &format!("{data}\"")), "{kind}");
    }
    assert!(!check("image/png", "/9j/4AAQ"));
    assert!(!check("image/webp", "UklGRgAAAABXQVZF"));
    assert!(file(&json!("text")).is_err());
    let text = |data: &str| {
      json!({
        "type": "document", "title": "a.md",
        "source": {"type": "text", "media_type": "text/plain", "data": data},
      })
    };
    assert_eq!(file(&text("# A")).ok(), Some(text("# A")));
    assert!(file(&text(" ")).is_err());
  }

  #[cfg(unix)]
  mod process {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;

    use super::*;

    const FAKE: &str = r#"#!/bin/sh
echo "$@" >> args
while read -r line; do
  case "$line" in
    *'"get_settings"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"settings:1","response":{"applied":{"model":"m1"}}}}' ;;
    *'"task_id":"t1"'*)
      echo '{"type":"control_response","response":{"subtype":"error","request_id":"stop:1","error":"can'"'"'t stop t1"}}' ;;
    *'"task_id":"t2"'*)
      echo '{"type":"control_response","response":{"subtype":"error","request_id":"stop:1","error":"can'"'"'t stop t2"}}' ;;
    *'"content":"hi"'*)
      echo '{"type":"system","subtype":"init","model":"m1"}'
      echo '{"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}'
      echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"text":"part"}}}'
      echo '{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"whole"}]}}'
      echo '{"type":"stream_event","event":{"type":"message_delta","usage":{"output_tokens":7}}}'
      echo '{"type":"stream_event","event":{"type":"message_stop"}}'
      echo '{"type":"result","is_error":false}' ;;
    *'"content":"die"'*)
      echo 'out of memory' >&2
      exit 3 ;;
  esac
done
"#;

    fn chats(dir: &std::path::Path) -> anyhow::Result<Arc<Chats>> {
      let claude = dir.join("claude");
      fs::write(&claude, FAKE)?;
      fs::set_permissions(&claude, fs::Permissions::from_mode(0o755))?;
      Ok(Chats::new(claude, dir.to_owned(), Ok(dir.join("history"))))
    }

    /// Everything a browser that opens the page now gets, once it includes `text`.
    fn log_with(
      chats: &Chats,
      text: &str,
    ) -> anyhow::Result<String> {
      let started = Instant::now();
      loop {
        let log = chats.messages_from(&mut 0)?;
        if log.contains(text) {
          return Ok(log);
        }
        anyhow::ensure!(
          started.elapsed() < Duration::from_secs(10),
          "no {text} in {log}"
        );
        thread::sleep(Duration::from_millis(10));
      }
    }

    #[test]
    fn restarts_claude_code_in_the_same_conversation() -> anyhow::Result<()> {
      let dir = tempfile::tempdir()?;
      let chats = chats(dir.path())?;
      let id = chats.create(None)?;
      log_with(&chats, r#""model":"m1""#)?;
      chats.prompt(&id, "hi", &[])?;
      let log = log_with(&chats, r#""type":"result""#)?;
      assert!(
        log.contains("whole") && log.contains("output_tokens"),
        "{log}"
      );
      assert!(!log.contains("part"), "{log}");

      chats.set_model(&id, "m2")?;
      chats.prompt(&id, "die", &[])?;
      let log = log_with(&chats, r#""subtype":"exited""#)?;
      assert!(
        log.contains("exit status: 3") && log.contains("out of memory"),
        "{log}"
      );
      let mut seen = chats
        .state
        .lock()
        .map_err(|_| anyhow::anyhow!("poisoned"))?
        .log
        .len();
      chats.prompt(&id, "hi", &[])?;
      while !chats.messages_from(&mut seen)?.contains("result") {}
      chats.stop()?;
      let args = fs::read_to_string(dir.path().join("args"))?;
      let runs: Vec<&str> = args.lines().collect();
      let [first, second] = runs[..] else {
        anyhow::bail!("{args}");
      };
      assert!(first.ends_with(&format!("--session-id {id}")), "{first}");
      assert!(
        second.ends_with(&format!("--resume {id} --model=m2")),
        "{second}"
      );
      Ok(())
    }

    #[test]
    fn keeps_the_order_of_the_tabs() -> anyhow::Result<()> {
      let dir = tempfile::tempdir()?;
      let chats = chats(dir.path())?;
      let order = || -> anyhow::Result<Vec<String>> {
        let log: Value = serde_json::from_str(&format!("[{}]", chats.messages_from(&mut 0)?))?;
        let entries = log.as_array().context("no list")?;
        let mut orders = entries
          .iter()
          .filter(|entry| entry["message"]["subtype"] == "order");
        let last = orders.next().context("no order")?;
        assert!(orders.next().is_none(), "{log}");
        Ok(serde_json::from_value(last["message"]["chats"].clone())?)
      };
      let a = chats.create(None)?;
      let b = chats.create(None)?;
      let c = chats.create(None)?;
      chats.reorder(&c, Some(&a))?;
      assert_eq!(order()?, [c.as_str(), a.as_str(), b.as_str()]);
      let d = chats.create(Some(&a))?;
      assert_eq!(order()?, [c.as_str(), d.as_str(), b.as_str()]);
      chats.reorder(&c, None)?;
      assert_eq!(order()?, [d.as_str(), b.as_str(), c.as_str()]);
      chats.reorder(&d, Some(&a))?;
      assert_eq!(order()?, [b.as_str(), c.as_str(), d.as_str()]);
      assert!(chats.reorder(&a, None).is_err());
      chats.stop()
    }

    #[test]
    fn forks_a_stored_chat() -> anyhow::Result<()> {
      let dir = tempfile::tempdir()?;
      let chats = chats(dir.path())?;
      let first = chats.create(None)?;
      assert!(chats.fork(&first, None).is_err());
      let history = dir.path().join("history");
      fs::create_dir(&history)?;
      let old = json!({"type": "user", "uuid": "a", "message": {"content": "old prompt"}});
      let last =
        json!({"type": "user", "uuid": "b", "parentUuid": "a", "message": {"content": "last"}});
      fs::write(
        history.join(format!("{first}.jsonl")),
        format!("{old}\n{last}"),
      )?;
      chats.prompt(&first, "hi", &[])?;
      log_with(&chats, r#""type":"result""#)?;
      chats.set_model(&first, "m2")?;
      let rewound = chats.fork(&first, Some("b"))?;
      let log = log_with(&chats, "old prompt")?;
      assert!(!log.contains(r#""text":"last""#), "{log}");
      // Also from one that isn't stored itself
      let fork = chats.fork(&rewound, None)?;
      let empty = chats.fork(&fork, Some("a"))?;
      for prompt in ["die", "hi", "die", "hi"] {
        let mut seen = chats.lock()?.log.len();
        chats.prompt(&fork, prompt, &[])?;
        let end = if prompt == "die" { "exited" } else { "result" };
        while !chats.messages_from(&mut seen)?.contains(end) {}
      }
      chats.stop()?;
      let args = fs::read_to_string(dir.path().join("args"))?;
      assert!(
        args.contains(&format!("permissions --session-id {empty} --model=m2")),
        "{args}"
      );
      let runs: Vec<&str> = args
        .lines()
        .filter_map(|line| Some(line.split_once("--resume ")?.1))
        .filter(|run| run.contains(&fork))
        .collect();
      let copy =
        format!("{first} --resume-session-at a --fork-session --session-id {fork} --model=m2");
      // A copy is only stored with its first answer
      assert_eq!(runs, [&copy, &copy, &format!("{fork} --model=m2")]);
      Ok(())
    }

    #[test]
    fn stops_a_subagent_only_if_asked() -> anyhow::Result<()> {
      let dir = tempfile::tempdir()?;
      let chats = chats(dir.path())?;
      let id = chats.create(None)?;
      chats.close_subagent(&id, "t1", false)?;
      chats.close_subagent(&id, "t2", true)?;
      let log = log_with(&chats, "can't stop t2")?;
      assert!(!log.contains("can't stop t1"), "{log}");
      for task in ["t1", "t2"] {
        assert!(log.contains(&format!(r#""task":"{task}""#)), "{log}");
      }
      chats.stop()
    }

    #[test]
    fn closes_and_replaces_chats() -> anyhow::Result<()> {
      let dir = tempfile::tempdir()?;
      let chats = chats(dir.path())?;
      let first = chats.create(None)?;
      let second = chats.create(None)?;
      chats.prompt(&first, "hi", &[])?;
      log_with(&chats, r#""type":"result""#)?;
      chats.close(&first)?;
      let log = chats.messages_from(&mut 0)?;
      assert!(
        log.contains(r#""subtype":"closed""#) && !log.contains("whole"),
        "{log}"
      );
      assert!(chats.prompt(&first, "hi", &[]).is_err());

      let old = Uuid::new_v4().to_string();
      assert!(!chats.resume(&old, Some(&second))?);
      assert!(chats.prompt(&second, "hi", &[]).is_ok());
      let history = dir.path().join("history");
      fs::create_dir(&history)?;
      let record = json!({"type": "user", "uuid": "a", "message": {"content": "old prompt"}});
      fs::write(history.join(format!("{old}.jsonl")), record.to_string())?;
      assert_eq!(chats.past()?.len(), 1);
      assert!(chats.resume(&old, Some(&second))?);
      chats.open_subagent(&old, "t1")?;
      log_with(&chats, r#""subtype":"subagent_opened""#)?;
      let log = log_with(&chats, "old prompt")?;
      assert!(log.contains(&format!(r#""replaces":"{second}""#)), "{log}");
      assert!(chats.prompt(&second, "hi", &[]).is_err());
      assert_eq!(chats.past()?.len(), 1);
      chats.stop()
    }
  }
}
