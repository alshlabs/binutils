//! `pi --mode mcp` is an MCP server over stdio that exposes tools for delegating work to pi:
//! `run`, `compact`, `list_models` and `list_sessions`. All of them talk to `pi --mode rpc`.
//!
//! `run` creates or resumes a session under `~/.cache/pi/sessions/<id>/`, starts
//! `pi --mode rpc --session-dir <folder> --session-id <id> --model <model>` in the session's
//! folder, sends it the prompt, streams progress as MCP progress notifications, closes pi's
//! stdin once it has settled, and returns pi's final assistant text followed by the session ID
//! and the size of the context.
//! Dialogs of pi's extensions are cancelled, as nobody can answer them. A session's `meta.json`
//! records its absolute `cwd`, `model`, `read_only` setting and a short label from its first
//! prompt. `read_only` restricts pi to `read,grep,find,ls` and disables MCP on every run.
//! `thinking` adds `--thinking <level>`; without it, a resumed session keeps the level it last
//! used. Sessions are locked while a run is active. A new session whose first run saves no
//! conversation is removed; other sessions are never deleted automatically.
//!
//! `compact` starts pi the same way on a session that isn't running, sends it `compact` instead
//! of a prompt, and returns the size of the context before and after.
//!
//! Each run appends to the session's `log`: who started it, with the ID of the tool call if Claude Code did, its settings, tool calls, streamed
//! text and thinking, token usage, and how it ended, with times in UTC. A starting server deletes
//! the logs that weren't written to for 7 days, and the folders in `~/.cache/pi/notes`, where the
//! skill keeps the notes of a plan, in which nothing changed for 30 days.
//!
//! `--list` prints the sessions and whether they are running, which their locks tell. `--tail`
//! and `--tail-raw` follow the log of a session until its run ends. `--watch` serves a web page on
//! localhost that shows both, and only reads the files of the sessions. `--tidy` deletes the
//! sessions that aren't running.
//!
//! `--install claude` writes the skill `/pi-subagent-review-loop` to Claude Code's user folder
//! (`CLAUDE_CONFIG_DIR`, default `~/.claude`), and asks before it replaces a different one.
//!
//! `list_sessions` returns the 20 most recently used and resumable sessions, newest first,
//! with the seconds since each was last used.
//! `list_models` asks `pi --mode rpc` for its models and prints them with the thinking levels
//! each supports and the default model; `pi --list-models` only says whether a model thinks.
//!
//! `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`).
//!
//! When the client cancels a call or closes stdin, pi is asked to stop, then killed if it
//! is still running after a grace period.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::IsTerminal;
use std::io::Read;
use std::io::StdoutLock;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::mpsc::Receiver;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use anyhow::Context;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use platform_rpc as rpc;
use platform_subagent_mcp as subagent_mcp;
use platform_subagent_mcp::Call;
use platform_subagent_mcp::CompactInput;
use platform_subagent_mcp::DeltaKind;
use platform_subagent_mcp::Descriptions;
use platform_subagent_mcp::LoopEnd;
use platform_subagent_mcp::Process;
use platform_subagent_mcp::RunExecution;
use platform_subagent_mcp::RunFailure;
use platform_subagent_mcp::RunInput;
use platform_subagent_mcp::SessionLock;
use platform_subagent_mcp::Step;
use platform_subagent_mcp::Subagent;
use platform_subagent_mcp::WorkerInput;
use platform_subagent_mcp::check_fixed;
use platform_subagent_mcp::collect_output;
use platform_subagent_mcp::create_session_dir;
use platform_subagent_mcp::lock_session;
use platform_subagent_mcp::read_session_meta;
use platform_subagent_mcp::remove_session_dir;
use platform_subagent_mcp::resolve_cwd;
use platform_subagent_mcp::short_text;
use platform_subagent_mcp::stop_child;
use platform_subagent_mcp::tool_error;
use platform_subagent_mcp::tool_text;
use platform_subagent_mcp::valid_session_id;
use platform_subagent_mcp::write_session_meta;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;

use super::install::Harness;
use super::install::install;
use super::list::list;
use super::notes::remove_old_notes;
use super::stats::Stats;
use super::tail::Styled;
use super::tail::tail;
use super::tidy::tidy;
use super::watch::watch;
use crate::pi;

const DEFAULT_MODEL: &str = "prospecta/deepseek-flash";
const PROMPT_ID: &str = "prompt";
const COMPACT_ID: &str = "compact";
const LIST_MODELS_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const SESSIONS_LIST_LIMIT: usize = 20;
const THINKING_LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];

const RUN_DESCRIPTION: &str = "Delegate a task to the pi coding agent and return its final answer. pi cannot see this conversation: a new session needs a self-contained prompt with file paths, constraints and the expected output. Pass session_id to follow up in the same session with its context kept. Returns the size of the context, which compact can reduce. Use one session per task. Parallel sessions share the filesystem, so give parallel writers separate git worktrees through cwd.";
const COMPACT_DESCRIPTION: &str = "Reduce the context of a pi session that isn't running, by replacing its older messages with a summary. Use it before continuing a session whose context has become large. Details that the summary leaves out are lost to pi: name in instructions what it must keep. Returns the context size before and after.";
const LIST_MODELS_DESCRIPTION: &str = "List the models pi can use, with the thinking levels each supports. Pass the first column to run's model parameter and one of the levels to its thinking parameter.";
const LIST_SESSIONS_DESCRIPTION: &str = "List the 20 most recently used pi subagent sessions, newest first, with their ID, label, cwd, model, read_only setting and last_used_secs_ago. Pass a session's ID to run as session_id to continue it.";

/// Run an MCP server over stdio that lets other agents delegate tasks to pi, or watch its sessions
#[derive(Debug, clap::Parser)]
#[command(name = "pi --mode mcp", bin_name = "pi --mode mcp")]
#[group(multiple = false)]
pub struct PiMcpCommand {
  /// List the sessions of all servers, running ones first
  #[arg(long)]
  list: bool,

  /// Follow what a session does until its run ends, in local time and with colors
  #[arg(long, value_name = "SESSION_ID")]
  tail: Option<String>,

  /// Like --tail, but print the log as it is stored, in UTC
  #[arg(long, value_name = "SESSION_ID")]
  tail_raw: Option<String>,

  /// Serve a web page on localhost that shows the sessions and follows what they do
  #[arg(long, value_name = "PORT", num_args = 0..=1, default_missing_value = "4774")]
  watch: Option<u16>,

  /// Delete every session that isn't running, with its conversation and log. They can't be
  /// continued or restored
  #[arg(long)]
  tidy: bool,

  /// Install the /pi-subagent-review-loop skill, which delegates coding to pi and reviews it
  #[arg(long, value_name = "HARNESS")]
  install: Option<Harness>,
}

pub fn main(args: &PiMcpCommand) -> anyhow::Result<()> {
  let run_dir = subagent_mcp::run_dir("pi")?;
  let sessions_dir = run_dir.join("sessions");
  let mut stdout = io::stdout().lock();
  let shown = if args.list {
    list(&sessions_dir, &mut stdout)
  } else if let Some(id) = &args.tail {
    tail_styled(&sessions_dir, id, stdout)
  } else if let Some(id) = &args.tail_raw {
    tail(&sessions_dir, id, &mut stdout)
  } else if let Some(port) = args.watch {
    watch(&sessions_dir, port, &mut stdout)
  } else if args.tidy {
    tidy(&sessions_dir, &mut stdout)
  } else if let Some(harness) = args.install {
    install(harness, &mut stdout)
  } else {
    remove_old_notes(&run_dir.join("notes"));
    return serve(sessions_dir, &mut stdout);
  };
  match shown {
    // Such as `--list | head`
    Err(error)
      if error
        .downcast_ref::<io::Error>()
        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe) =>
    {
      Ok(())
    }
    shown => shown,
  }
}

fn tail_styled(
  sessions_dir: &Path,
  id: &str,
  stdout: StdoutLock,
) -> anyhow::Result<()> {
  let colors =
    stdout.is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
  let timezone = TimeZone::system();
  let today = timezone.to_datetime(Timestamp::now()).date();
  let mut out = Styled::new(stdout, colors, timezone, today);
  tail(sessions_dir, id, &mut out)?;
  Ok(out.finish()?)
}

fn serve(
  sessions_dir: PathBuf,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let model = match std::env::var_os("PI_MODEL") {
    Some(model) => model.to_string_lossy().into_owned(),
    None => DEFAULT_MODEL.to_owned(),
  };
  let pi = Pi {
    model,
    sessions_dir,
    lib_dir: pi::lib_dir()?,
  };
  subagent_mcp::serve(&pi, &pi.sessions_dir, io::stdin(), out)
}

#[derive(Clone)]
struct Pi {
  model: String,
  sessions_dir: PathBuf,
  lib_dir: PathBuf,
}

impl Subagent for Pi {
  const NAME: &'static str = "pi";
  const THINKING_LEVELS: &'static [&'static str] = &THINKING_LEVELS;

  fn descriptions(&self) -> Descriptions {
    Descriptions {
      run: RUN_DESCRIPTION.to_owned(),
      list_models: LIST_MODELS_DESCRIPTION.to_owned(),
      list_sessions: LIST_SESSIONS_DESCRIPTION.to_owned(),
      compact: Some(COMPACT_DESCRIPTION.to_owned()),
      read_only: "Only let pi read and search files (default false). Fixed when the session is created".to_owned(),
      model: format!("pi model, as provider/id (default {}); see list_models. Fixed when the session is created", self.model),
      thinking: "Thinking level; see list_models for what each model supports, as pi uses the nearest supported level. Defaults to pi's setting, or in a continued session to the level it last used".to_owned(),
    }
  }

  fn run(
    &self,
    call: &mut Call,
    input: RunInput,
  ) -> RunExecution {
    let command = json!({"id": PROMPT_ID, "type": "prompt", "message": input.prompt});
    execute_run(call, self, &input, command)
  }

  fn compact(
    &self,
    call: &mut Call,
    input: CompactInput,
  ) -> RunExecution {
    let mut command = json!({"id": COMPACT_ID, "type": "compact"});
    if let Some(instructions) = input.instructions {
      command["customInstructions"] = json!(instructions);
    }
    let input = RunInput {
      session_id: Some(input.session_id),
      ..RunInput::default()
    };
    execute_run(call, self, &input, command)
  }

  fn list_models(
    &self,
    call: &mut Call,
  ) -> Value {
    list_models_worker(&call.inputs, &self.lib_dir, &self.model)
  }

  fn list_sessions(&self) -> Value {
    list_sessions_worker(&self.sessions_dir)
  }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
  pub cwd: String,
  pub model: String,
  pub read_only: bool,
  pub label: String,
}

struct SessionSetup {
  id: String,
  dir: PathBuf,
  meta: SessionMeta,
  lock: SessionLock,
  created: bool,
}

fn execute_run(
  call: &mut Call,
  pi: &Pi,
  input: &RunInput,
  rpc_command: Value,
) -> RunExecution {
  let setup = match prepare_session(input, &pi.sessions_dir, &pi.model) {
    Ok(setup) => setup,
    Err(error) => {
      return RunExecution {
        result: Err(RunFailure::Message(error)),
        session_id: None,
        context: None,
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
  let args = pi_args(&id, &dir, &meta, input.thinking.as_deref());
  let mut command = pi::pi_command(&pi.lib_dir);
  command.args(args).current_dir(&meta.cwd);
  let settings = format!(
    "model={} thinking={} read_only={} cwd={}",
    meta.model,
    input.thinking.as_deref().unwrap_or("default"),
    meta.read_only,
    meta.cwd
  );
  let mut used = Stats::new(Instant::now());
  let result = call.log_run(&dir, &settings, |call| {
    let new_session = created.then_some(&id);
    run_pi(call, &mut command, rpc_command, new_session, &mut used)
  });
  drop(lock);
  finalize_session(result, id, &dir, created, used.last_context())
}

/// `new_session` is the id of a session that pi creates, which it warns about.
fn run_pi(
  call: &mut Call,
  command: &mut Command,
  rpc_command: Value,
  new_session: Option<&String>,
  used: &mut Stats,
) -> Result<String, RunFailure> {
  let mut process = Process::spawn(command, call)?;
  if let Some(commands) = &process.commands
    && let Err(error) = commands.send(rpc_command)
  {
    eprintln!("pi mcp: send the command to pi: {error}");
  }
  let mut last = None;
  let mut accepted = false;
  let mut tools = HashMap::new();
  let end = subagent_mcp::drive(call, &mut process.child, |event| {
    converse(event, &mut process.commands, &mut accepted, &mut last);
    let usage = used.on_event(event, Instant::now());
    [
      tool_output(event, &mut tools).map_or(Step::Quiet, Step::Log),
      note_event(event, &mut last),
      usage.map_or(Step::Quiet, Step::Log),
    ]
  });
  if let Some(summary) = used.summary(Instant::now())
    && let Err(error) = call.log_entry(&summary)
  {
    eprintln!("pi mcp: log the summary of a run: {error:#}");
  }
  match end {
    LoopEnd::Exited(status) => {
      let stderr = process.finish()?;
      let stderr = match new_session {
        Some(id) => strip_new_session_warning(&stderr, id),
        None => stderr,
      };
      finish_run(status, last.as_ref(), &stderr)
    }
    LoopEnd::Canceled | LoopEnd::Done => {
      stop_child(&mut process.child);
      Err(RunFailure::Aborted)
    }
    LoopEnd::Failed(message) => {
      stop_child(&mut process.child);
      Err(RunFailure::Message(message))
    }
  }
}

fn finalize_session(
  result: Result<String, RunFailure>,
  id: String,
  dir: &Path,
  created: bool,
  context: Option<String>,
) -> RunExecution {
  let saved = match saved_conversation(dir, &id) {
    Ok(saved) => Some(saved),
    Err(error) => {
      eprintln!("pi mcp: check session {id}: {error:#}");
      None
    }
  };
  if created && saved == Some(false) {
    remove_session_dir(dir);
  }
  if saved != Some(true) {
    return RunExecution {
      result,
      session_id: None,
      context: None,
    };
  }
  if result.is_ok()
    && let Err(error) = touch_last_used(dir, &id)
  {
    eprintln!("pi mcp: update last-used time for {id}: {error:#}");
  }
  RunExecution {
    result,
    session_id: Some(id),
    context,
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

fn session_dir(
  sessions_dir: &Path,
  id: &str,
) -> PathBuf {
  sessions_dir.join(id)
}

pub fn find_session_file(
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
  let lock = match lock_session(&dir, &id) {
    Ok(lock) => lock,
    Err(error) => {
      remove_session_dir(&dir);
      return Err(error);
    }
  };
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
  let meta: SessionMeta =
    read_session_meta(&dir).map_err(|error| format!("session {id}: {error:#}"))?;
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
  check_fixed(id, input, &meta.cwd, meta.read_only, Some(&meta.model))?;
  let lock = lock_session(&dir, id)?;
  Ok(SessionSetup {
    id: id.to_owned(),
    dir,
    meta,
    lock,
    created: false,
  })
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

/// Pi's side of the RPC protocol that needs a reaction: ends the conversation once the command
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
        // For the context limit of the model
        if let Some(commands) = commands
          && let Err(error) = commands.send(json!({"type": "get_state"}))
        {
          eprintln!("pi mcp: ask pi for its state: {error}");
        }
      }
    }
    // A compaction ends with its own response, not with pi settling
    Some("response") if field("id") == Some(COMPACT_ID) => {
      *last = Some(match (field("error"), event.get("data")) {
        (None, Some(result)) => {
          json!({"stopReason": "stop", "content": [{"type": "text", "text": compacted(result)}]})
        }
        (error, _) => json!({"stopReason": "error", "errorMessage": error}),
      });
      *commands = None;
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
        eprintln!("pi mcp: cancel a dialog of pi: {error}");
      }
    }
    _ => {}
  }
}

fn compacted(result: &Value) -> String {
  let tokens = |key: &str| js_display(result.get(key));
  format!(
    "compacted from {} to about {} tokens",
    tokens("tokensBefore"),
    tokens("estimatedTokensAfter")
  )
}

fn note_event(
  event: &Value,
  last: &mut Option<Value>,
) -> Step {
  let kind = event.get("type").and_then(Value::as_str);
  if kind == Some("message_end")
    && event.pointer("/message/role").and_then(Value::as_str) == Some("assistant")
    && let Some(message) = event.get("message")
  {
    *last = Some(message.clone());
  }
  match kind {
    Some("message_update") => delta(event).unwrap_or(Step::Quiet),
    // The log has these already, as its own start and as streamed text
    Some("agent_start" | "message_end") => describe(event).map_or(Step::Quiet, Step::Progress),
    _ => describe(event).map_or(Step::Quiet, Step::Note),
  }
}

/// The output of a tool that ended, after the entry its call has in the log. `tools` keeps those
/// of the running calls by their id.
fn tool_output(
  event: &Value,
  tools: &mut HashMap<String, String>,
) -> Option<String> {
  let id = event.get("toolCallId")?.as_str()?;
  match event.get("type")?.as_str()? {
    "tool_execution_start" => {
      tools.insert(id.to_owned(), describe(event)?);
      None
    }
    "tool_execution_end" => {
      let call = tools.remove(id)?;
      let output = event.get("result").map_or_default(text_of);
      Some(format!("[output] {call}\n{output}"))
    }
    _ => None,
  }
}

fn delta(event: &Value) -> Option<Step> {
  let update = event.get("assistantMessageEvent")?;
  let (kind, new_message) = match update.get("type")?.as_str()? {
    "text_start" => (DeltaKind::Text, true),
    "text_delta" => (DeltaKind::Text, false),
    "thinking_start" => (DeltaKind::Thinking, true),
    "thinking_delta" => (DeltaKind::Thinking, false),
    _ => return None,
  };
  let text = update.get("delta").and_then(Value::as_str);
  Some(Step::Delta {
    kind,
    text: text.unwrap_or_default().to_owned(),
    new_message,
  })
}

fn describe(event: &Value) -> Option<String> {
  match event.get("type").and_then(Value::as_str)? {
    "agent_start" => Some("started".to_owned()),
    "compaction_start" => Some("compacting".to_owned()),
    "compaction_end" => event.get("result").map(compacted),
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

fn list_models_worker(
  rx: &Receiver<WorkerInput>,
  lib_dir: &Path,
  model: &str,
) -> Value {
  let mut command = pi::pi_command(lib_dir);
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
        eprintln!("pi mcp: skip unreadable sessions entry: {error}");
        continue;
      }
    };
    let name = entry.file_name();
    let Some(id) = name.to_str() else {
      eprintln!("pi mcp: skip non-UTF-8 session folder {}", name.display());
      continue;
    };
    if !valid_session_id(id) {
      eprintln!("pi mcp: skip invalid session folder {id:?}");
      continue;
    }
    let dir = entry.path();
    let meta: SessionMeta = match read_session_meta(&dir) {
      Ok(meta) => meta,
      Err(error) => {
        eprintln!("pi mcp: skip session {id}: {error:#}");
        continue;
      }
    };
    let jsonl = match find_session_file(&dir, id) {
      Ok(Some(path)) => path,
      Ok(None) => {
        eprintln!("pi mcp: skip session {id}: session {id} has no saved pi conversation");
        continue;
      }
      Err(error) => {
        eprintln!("pi mcp: skip session {id}: {error:#}");
        continue;
      }
    };
    match has_saved_conversation(&jsonl) {
      Ok(true) => {}
      Ok(false) => {
        eprintln!("pi mcp: skip session {id}: no saved pi conversation");
        continue;
      }
      Err(error) => {
        eprintln!("pi mcp: skip session {id}: {error:#}");
        continue;
      }
    }
    let header_cwd = match read_session_header_cwd(&jsonl, id) {
      Ok(cwd) => cwd,
      Err(error) => {
        eprintln!("pi mcp: skip session {id}: {error:#}");
        continue;
      }
    };
    if header_cwd != meta.cwd {
      eprintln!("pi mcp: skip session {id}: cwd does not match its metadata");
      continue;
    }
    let modified = match fs::metadata(&jsonl).and_then(|meta| meta.modified()) {
      Ok(modified) => modified,
      Err(error) => {
        eprintln!("pi mcp: skip session {id}: {error}");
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

#[cfg(test)]
mod tests {
  use std::sync::mpsc;

  use super::*;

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
  fn names_the_call_of_an_output() {
    let mut tools = HashMap::new();
    let mut output = |event: Value| tool_output(&event, &mut tools);
    for (id, command) in [("1", "ls"), ("2", "pwd")] {
      let start = json!({"type": "tool_execution_start", "toolCallId": id, "toolName": "bash", "args": {"command": command}});
      assert_eq!(output(start), None);
    }
    let end = json!({"type": "tool_execution_end", "toolCallId": "2", "result": {"content": [{"type": "text", "text": "/a\n"}]}});
    assert_eq!(output(end), Some("[output] bash: pwd\n/a\n".to_owned()));
    let end = json!({"type": "tool_execution_end", "toolCallId": "1", "result": {"content": []}});
    assert_eq!(output(end), Some("[output] bash: ls\n".to_owned()));
  }

  #[test]
  fn joins_text_blocks() {
    let message = json!({"content": [{"type": "text", "text": "a"}, {"type": "image", "data": "x"}, {"type": "text", "text": "b"}]});
    assert_eq!(text_of(&message), "a\nb");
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

  #[cfg(unix)]
  fn passing_status() -> anyhow::Result<ExitStatus> {
    Ok(Command::new("true").status()?)
  }

  #[cfg(windows)]
  fn passing_status() -> anyhow::Result<ExitStatus> {
    Ok(Command::new("cmd").args(["/C", "exit 0"]).status()?)
  }

  /// Writes an executable script as the pi of the returned `lib` folder. `install` does the
  /// writing: a process another test starts could inherit our open file, and running the
  /// script would fail with "text file busy".
  #[cfg(unix)]
  fn fake_pi(
    dir: &Path,
    script: &str,
  ) -> anyhow::Result<PathBuf> {
    let source = dir.join("fake-pi.sh");
    let pi = dir.join("pi").join("pi");
    std::fs::create_dir_all(dir.join("pi"))?;
    std::fs::write(&source, format!("#!/bin/sh\n{script}"))?;
    let status = Command::new("install")
      .args(["-m", "755"])
      .args([&source, &pi])
      .status()?;
    anyhow::ensure!(status.success(), "install the fake pi: {status}");
    Ok(dir.to_owned())
  }

  /// Runs a `run` tool call against a fake pi script in the run's `cwd`.
  #[cfg(unix)]
  fn with_fake_pi(
    script: &str,
    prompt: &str,
    talk: impl FnOnce(&mut dyn BufRead, io::PipeWriter) -> anyhow::Result<()>,
  ) -> anyhow::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    let lib_dir = fake_pi(dir.path(), script)?;
    let call = json!({
      "name": "run",
      "arguments": {"prompt": prompt, "cwd": dir.path(), "thinking": "low"},
      "_meta": {"progressToken": "t"},
    });
    with_server(
      lib_dir,
      &dir.path().join("logs"),
      |reader, mut client_out| {
        rpc::write(&mut client_out, &rpc::request(1, "tools/call", &call))?;
        talk(reader, client_out)
      },
    )?;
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
IFS= read -r state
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

  /// Streams an answer, and fails when the session is continued.
  #[cfg(unix)]
  const LOGGED_RUN: &str = r#"
dir=
id=
while [ "$#" -gt 0 ]; do
  case "$1" in
    --session-dir) dir="$2"; shift 2 ;;
    --session-id) id="$2"; shift 2 ;;
    *) shift ;;
  esac
done
session="$dir/2026-12-29T00-00-00-000Z_$id.jsonl"
if [ -e "$session" ]; then
  echo broken >&2
  exit 3
fi
printf '{"type":"session","version":3,"id":"%s","cwd":"%s"}\n' "$id" "$PWD" > "$session"
IFS= read -r prompt
cat <<'JSON'
{"id":"prompt","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}
{"type":"response","command":"get_state","success":true,"data":{"model":{"contextWindow":1000}}}
{"type":"agent_start"}
{"type":"turn_start"}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_start"}}
{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"secret"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_start"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"let me"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":" look\nnow"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"text","text":"let me look\nnow"}]}}
{"type":"tool_execution_start","toolCallId":"1","toolName":"bash","args":{"command":"ls"}}
{"type":"tool_execution_end","toolCallId":"1","toolName":"bash","result":{"content":[{"type":"text","text":"gone\n"}]},"isError":true}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"one"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_start"}}
{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"two"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"two"}],"usage":{"output":20,"totalTokens":500}}}
JSON
printf '{"type":"message","message":{"role":"user","content":"hi"}}\n' >> "$session"
echo '{"type":"agent_settled"}'
cat > /dev/null
"#;

  #[cfg(unix)]
  #[test]
  fn logs_a_run_and_its_follow_up() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lib_dir = fake_pi(dir.path(), LOGGED_RUN)?;
    let sessions = dir.path().join("run").join("sessions");
    with_server(
      lib_dir,
      &dir.path().join("run"),
      |reader, mut client_out| {
        let client = json!({
          "protocolVersion": "2025-06-18",
          "capabilities": {},
          "clientInfo": {"name": "a client", "version": "1"},
        });
        rpc::write(&mut client_out, &rpc::request(1, "initialize", &client))?;
        receive(reader)?;
        let mut call = json!({
          "name": "run",
          "arguments": {"prompt": "hi", "cwd": dir.path(), "thinking": "low"},
          "_meta": {"progressToken": "t", "claudecode/toolUseId": "toolu_1"},
        });
        rpc::write(&mut client_out, &rpc::request(2, "tools/call", &call))?;
        for expected in ["started", "let me look now", "bash: ls", "bash failed"] {
          let progress = receive(reader)?;
          let message = progress.pointer("/params/message").and_then(Value::as_str);
          assert!(
            message.is_some_and(|message| message.ends_with(&format!("s] {expected}"))),
            "{progress}"
          );
        }
        let response = receive(reader)?;
        let id = response
          .pointer("/result/content/1/text")
          .and_then(Value::as_str)
          .and_then(|text| text.strip_prefix("session_id: "))
          .with_context(|| response.to_string())?
          .to_owned();
        assert_eq!(
          response.pointer("/result/content/2/text"),
          Some(&json!("context: 500/1000 (50%)"))
        );
        call["arguments"] = json!({"prompt": "hi", "session_id": id});
        call["_meta"] = json!({});
        rpc::write(&mut client_out, &rpc::request(3, "tools/call", &call))?;
        let response = receive(reader)?;
        let log = subagent_mcp::log_path(&sessions.join(&id));
        let error = response.to_string();
        assert!(
          error.contains(&format!("\\nLog: {}", log.display())),
          "{error}"
        );
        let mut entries = Vec::new();
        let text = fs::read_to_string(log)?;
        for line in text.lines() {
          let entry = line.split_once("Z ").map_or(line, |(_, entry)| entry);
          // Their numbers depend on how fast the test runs
          let timed = ["  time  ", "  tokens  "];
          let label = timed.iter().find(|label| entry.starts_with(**label));
          entries.push(label.map_or(entry, |label| label.trim_end()));
        }
        let cwd = dunce::canonicalize(dir.path())?;
        let settings = |thinking| {
          format!(
            "model=p/m thinking={thinking} read_only=false cwd={}",
            cwd.display()
          )
        };
        let started = format!("started by a client (pid {})", std::process::id());
        assert_eq!(
          entries,
          [
            format!("{started} for toolu_1").as_str(),
            settings("low").as_str(),
            "[thinking] secret",
            "[text] let me look",
            "  now",
            "bash: ls",
            "[output] bash: ls",
            "  gone",
            "bash failed",
            "[text] one",
            "[text] two",
            "summary:",
            "  time",
            "  tokens",
            "  context   500/1000 (50%)",
            "  activity  1 responses, 1 tool calls, 1 failed",
            "done",
            started.as_str(),
            settings("default").as_str(),
            "failed: pi failed (exit 3): broken",
          ]
        );
        Ok(())
      },
    )
  }

  /// Calls a tool on the saved session `s1`, with a fake pi that puts the command it gets in
  /// the file `command`.
  #[cfg(unix)]
  fn call_saved_session(
    name: &str,
    mut arguments: Value,
    answer: &str,
  ) -> anyhow::Result<(Value, Value)> {
    let dir = tempfile::tempdir()?;
    let script = format!(
      "IFS= read -r command\nprintf '%s' \"$command\" > command\ncat <<'JSON'\n{answer}\nJSON\ncat > /dev/null\n"
    );
    let lib_dir = fake_pi(dir.path(), &script)?;
    let cwd = dir.path().to_string_lossy().into_owned();
    session_dir_with_jsonl(&dir.path().join("sessions"), "s1", &cwd, "x")?;
    arguments["session_id"] = json!("s1");
    let mut response = Value::Null;
    with_server(lib_dir, dir.path(), |reader, mut client_out| {
      let call = json!({"name": name, "arguments": arguments});
      rpc::write(&mut client_out, &rpc::request(1, "tools/call", &call))?;
      response = receive(reader)?;
      Ok(())
    })?;
    let command = serde_json::from_slice(&fs::read(dir.path().join("command"))?)?;
    Ok((command, response["result"].take()))
  }

  #[cfg(unix)]
  #[test]
  fn compacts_a_session() -> anyhow::Result<()> {
    let (command, result) = call_saved_session(
      "compact",
      json!({"instructions": "keep the plan"}),
      r#"{"id":"compact","type":"response","command":"compact","success":true,"data":{"summary":"s","tokensBefore":150000,"estimatedTokensAfter":32000}}"#,
    )?;
    assert_eq!(
      command,
      json!({"id": "compact", "type": "compact", "customInstructions": "keep the plan"})
    );
    assert_eq!(
      result,
      json!({"content": [
        {"type": "text", "text": "compacted from 150000 to about 32000 tokens"},
        {"type": "text", "text": "session_id: s1"},
      ]})
    );

    let (command, result) = call_saved_session(
      "compact",
      json!({}),
      r#"{"id":"compact","type":"response","command":"compact","success":false,"error":"Nothing to compact"}"#,
    )?;
    assert_eq!(command, json!({"id": "compact", "type": "compact"}));
    assert_eq!(result["isError"], true);
    assert!(
      result.to_string().contains("Nothing to compact"),
      "{result}"
    );
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn returns_the_context_of_a_failed_run() -> anyhow::Result<()> {
    let (_, result) = call_saved_session(
      "run",
      json!({"prompt": "hi"}),
      r#"{"id":"prompt","type":"response","command":"prompt","success":true,"data":{"disposition":"started"}}
{"type":"message_end","message":{"role":"assistant","stopReason":"length","content":[],"usage":{"output":20,"totalTokens":500}}}
{"type":"agent_settled"}"#,
    )?;
    assert_eq!(result["isError"], true);
    assert!(
      result
        .to_string()
        .contains("\\nsession_id: s1\\ncontext: 500"),
      "{result}"
    );
    Ok(())
  }

  #[test]
  fn resumes_a_session_with_the_old_prefix() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let cwd = root.path().join("project");
    std::fs::create_dir_all(&cwd)?;
    let cwd_text = cwd.to_string_lossy().into_owned();
    session_dir_with_jsonl(&sessions, "session-old", &cwd_text, "old")?;
    let setup = prepare_session(
      &RunInput {
        prompt: "x".to_owned(),
        session_id: Some("session-old".to_owned()),
        ..RunInput::default()
      },
      &sessions,
      "default",
    )
    .map_err(anyhow::Error::msg)?;
    assert_eq!(setup.id, "session-old");
    assert!(!setup.created);
    Ok(())
  }

  #[test]
  fn starts_session_ids_with_the_pid_of_the_server() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let (id, _dir) = create_session_dir(&root.path().join("sessions"))?;
    assert!(id.starts_with(&format!("{}_", std::process::id())), "{id}");
    assert!(valid_session_id(&id), "{id}");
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
    std::fs::write(dir.join("meta.json"), serde_json::to_vec(&meta)?)?;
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
    let cwd_text = dunce::canonicalize(&cwd)?.to_string_lossy().into_owned();
    let dir = session_dir_with_jsonl(&sessions, "s1", &cwd_text, "first")?;
    let meta: SessionMeta = read_session_meta(&dir)?;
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
    std::fs::write(empty_dir.join("meta.json"), serde_json::to_vec(&meta)?)?;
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
    let meta: SessionMeta = read_session_meta(&dir_a)?;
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
    std::fs::write(corrupt.join("meta.json"), "{bad")?;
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

  /// Runs the MCP server over pipes with the pi in the given `lib` folder and run dir.
  #[cfg(unix)]
  fn with_server(
    lib_dir: PathBuf,
    run_dir: &Path,
    talk: impl FnOnce(&mut dyn BufRead, io::PipeWriter) -> anyhow::Result<()>,
  ) -> anyhow::Result<()> {
    let pi = Pi {
      model: "p/m".to_owned(),
      sessions_dir: run_dir.join("sessions"),
      lib_dir,
    };
    let sessions_dir = pi.sessions_dir.clone();
    let (server_in, client_out) = io::pipe()?;
    let (client_in, mut server_out) = io::pipe()?;
    let handle =
      thread::spawn(move || subagent_mcp::serve(&pi, &sessions_dir, server_in, &mut server_out));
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
    let cwd_text = dunce::canonicalize(&cwd)?.to_string_lossy().into_owned();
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
    let resumed = prepare_session(&resume, &sessions, "default").map_err(anyhow::Error::msg)?;
    assert_eq!(resumed.id, id);
    assert!(!resumed.created);
    Ok(())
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
    let lib_dir = fake_pi(&project, script)?;
    with_server(lib_dir, &run_dir, |reader, mut client_out| {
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
    let lib_dir = fake_pi(&project, resume_script)?;
    with_server(lib_dir, &run_dir, |reader, mut client_out| {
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
