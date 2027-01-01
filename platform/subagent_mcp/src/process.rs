use std::io;
use std::io::BufReader;
use std::io::Read;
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

use anyhow::Context;
use platform_rpc as rpc;
use serde_json::Value;

use crate::log::DeltaKind;
use crate::server::Call;
use crate::server::RunFailure;
use crate::server::WorkerInput;

const POLL: Duration = Duration::from_millis(50);
const STOP_GRACE: Duration = Duration::from_secs(3);
const STDERR_MAX_BYTES: usize = 32_768;
const STDERR_MAX_CHARS: usize = 4_000;

/// An agent that reads and writes one JSON message per line. Its messages arrive in the
/// call's `inputs`.
pub struct Process {
  pub child: Child,
  /// Messages for the agent; dropping it closes the agent's stdin.
  pub commands: Option<Sender<Value>>,
  stdin: JoinHandle<io::Result<()>>,
  stdout: JoinHandle<io::Result<()>>,
  stderr: JoinHandle<io::Result<Vec<u8>>>,
}

impl Process {
  pub fn spawn(
    command: &mut Command,
    call: &Call,
  ) -> Result<Process, RunFailure> {
    let mut child = command
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .stderr(Stdio::piped())
      .spawn()
      .map_err(|error| {
        RunFailure::Message(format!(
          "start {}: {error}",
          command.get_program().display()
        ))
      })?;
    let (Some(stdin), Some(stdout), Some(stderr)) =
      (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
      stop_child(&mut child);
      return Err(RunFailure::Message(
        "the agent started without piped stdio".to_owned(),
      ));
    };
    let (commands, outbox) = mpsc::channel();
    Ok(Process {
      child,
      commands: Some(commands),
      stdin: thread::spawn(move || write_commands(stdin, &outbox)),
      stdout: spawn_stdout_reader(stdout, call.sender.clone()),
      stderr: thread::spawn(move || read_stderr_tail(stderr)),
    })
  }

  /// The end of the stderr of an agent that has exited. Don't call it for a stopped one:
  /// something it started can keep its pipes open.
  pub fn finish(self) -> Result<String, RunFailure> {
    drop(self.commands);
    join_pipe(self.stdout, "read the agent's stdout")?;
    join_pipe(self.stdin, "write to the agent")?;
    let stderr = String::from_utf8_lossy(&collect_output(self.stderr)).into_owned();
    Ok(limit_tail(&stderr, STDERR_MAX_CHARS))
  }

  /// Closes the agent's stdin, on which it should exit, and stops it if it doesn't.
  pub fn close(mut self) {
    self.commands = None;
    if !exits(&mut self.child) {
      stop_child(&mut self.child);
    }
  }
}

pub enum Step {
  Quiet,
  /// Something to log and to report as progress.
  Note(String),
  /// Something to log only.
  Log(String),
  /// Something to report as progress only.
  Progress(String),
  /// Streamed text, logged only.
  Delta {
    kind: DeltaKind,
    text: String,
    /// Whether it starts a message rather than continues one.
    new_message: bool,
  },
  /// Nothing more is expected from the agent.
  Done,
}

pub enum LoopEnd {
  Canceled,
  Done,
  Exited(ExitStatus),
  Failed(String),
}

/// Handles the agent's messages with `on_event` and reports progress, until the agent exits,
/// `on_event` is done or the client cancels. The caller stops an agent that hasn't exited.
pub fn drive<S: IntoIterator<Item = Step>>(
  call: &mut Call,
  child: &mut Child,
  mut on_event: impl FnMut(&Value) -> S,
) -> LoopEnd {
  let mut heartbeat = call.heartbeat();
  let mut current = "starting".to_owned();
  let mut status = None;
  let mut stdout_closed = false;
  loop {
    if heartbeat.is_some_and(|at| Instant::now() >= at) {
      if !call.progress(&current) {
        return LoopEnd::Canceled;
      }
      heartbeat = call.heartbeat();
    }
    if status.is_none() {
      match child.try_wait() {
        Ok(Some(exit)) => status = Some(exit),
        Ok(None) => {}
        Err(error) => {
          return LoopEnd::Failed(format!("wait for the agent: {error}"));
        }
      }
    }
    if stdout_closed && let Some(exit) = status {
      return LoopEnd::Exited(exit);
    }
    let timeout = loop_timeout(heartbeat, stdout_closed);
    let input = match timeout {
      Some(timeout) => match call.inputs.recv_timeout(timeout) {
        Ok(input) => Some(input),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => {
          return LoopEnd::Canceled;
        }
      },
      None => {
        if let Ok(input) = call.inputs.recv() {
          Some(input)
        } else {
          return LoopEnd::Canceled;
        }
      }
    };
    let Some(input) = input else {
      continue;
    };
    match input {
      WorkerInput::Event(event) => {
        for step in on_event(&event) {
          match step {
            Step::Quiet => {}
            Step::Note(message) => {
              if let Err(error) = call.log_entry(&message) {
                return LoopEnd::Failed(format!("{error:#}"));
              }
              current = message;
              if !call.progress(&current) {
                return LoopEnd::Canceled;
              }
            }
            Step::Log(message) => {
              if let Err(error) = call.log_entry(&message) {
                return LoopEnd::Failed(format!("{error:#}"));
              }
            }
            Step::Progress(message) => {
              current = message;
              if !call.progress(&current) {
                return LoopEnd::Canceled;
              }
            }
            Step::Delta {
              kind,
              text,
              new_message,
            } => {
              if let Err(error) = call.log_delta(kind, &text, new_message) {
                return LoopEnd::Failed(format!("{error:#}"));
              }
            }
            Step::Done => return LoopEnd::Done,
          }
        }
      }
      WorkerInput::StdoutEof => stdout_closed = true,
      WorkerInput::Cancel => return LoopEnd::Canceled,
    }
  }
}

/// How long to wait for input: until the heartbeat, and polling for the exit once stdout has
/// closed.
fn loop_timeout(
  heartbeat: Option<Instant>,
  stdout_closed: bool,
) -> Option<Duration> {
  let heartbeat = heartbeat.map(|at| at.saturating_duration_since(Instant::now()));
  if stdout_closed {
    Some(heartbeat.map_or(POLL, |wait| wait.min(POLL)))
  } else {
    heartbeat
  }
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
              eprintln!("subagent-mcp: ignore an unreadable line from the agent: {error}");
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

/// Writes commands to the agent until their sender is dropped, then closes its stdin. An
/// agent that has exited already says why in its status and stderr.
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

#[must_use]
pub fn collect_output(handle: JoinHandle<io::Result<Vec<u8>>>) -> Vec<u8> {
  match handle.join() {
    Ok(Ok(bytes)) => bytes,
    Ok(Err(error)) => {
      eprintln!("subagent-mcp: read the agent's output: {error}");
      Vec::new()
    }
    Err(_) => {
      eprintln!("subagent-mcp: agent output reader failed");
      Vec::new()
    }
  }
}

/// Whether the child exits within the grace period.
fn exits(child: &mut Child) -> bool {
  let started = Instant::now();
  while started.elapsed() < STOP_GRACE {
    if let Ok(Some(_)) = child.try_wait() {
      return true;
    }
    thread::sleep(POLL);
  }
  false
}

/// Asks the agent to stop, so it can stop the commands it runs, then kills it.
pub fn stop_child(child: &mut Child) {
  // Never signal a pid that has been reaped: it may belong to another process
  if let Ok(Some(_)) = child.try_wait() {
    return;
  }
  if let Err(error) = terminate(child) {
    eprintln!("subagent-mcp: stop the agent: {error:#}");
  }
  if !exits(child)
    && let Err(error) = child.kill().and_then(|()| child.wait().map(drop))
  {
    eprintln!("subagent-mcp: kill the agent: {error}");
  }
}

#[cfg(unix)]
fn terminate(child: &Child) -> anyhow::Result<()> {
  let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id())?);
  nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGTERM).context("send SIGTERM")
}

/// Windows has no SIGTERM, and the agent can be the child of a wrapper there, so end the tree.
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
