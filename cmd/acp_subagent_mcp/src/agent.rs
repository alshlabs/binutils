use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;
use std::time::Instant;

use platform_subagent_mcp::Call;
use platform_subagent_mcp::Descriptions;
use platform_subagent_mcp::LoopEnd;
use platform_subagent_mcp::Process;
use platform_subagent_mcp::RunExecution;
use platform_subagent_mcp::RunFailure;
use platform_subagent_mcp::RunInput;
use platform_subagent_mcp::Step;
use platform_subagent_mcp::Subagent;
use platform_subagent_mcp::WorkerInput;
use platform_subagent_mcp::drive;
use platform_subagent_mcp::resolve_cwd;
use platform_subagent_mcp::tool_error;
use platform_subagent_mcp::tool_text;
use serde_json::Value;

use crate::conversation::Conversation;
use crate::conversation::State;
use crate::session;
use crate::session::Session;

const CANCEL_GRACE: Duration = Duration::from_secs(3);

const RUN_DESCRIPTION: &str = "Delegate a task to a coding agent and return its final answer. The agent cannot see this conversation: a new session needs a self-contained prompt with file paths, constraints and the expected output. Pass session_id to follow up in the same session with its context kept. Use one session per task. Parallel sessions share the filesystem, so give parallel writers separate git worktrees through cwd.";
const LIST_MODELS_DESCRIPTION: &str = "List the models the agent offers, and the thinking levels of its default model. Pass the first column to run's model parameter.";
const LIST_SESSIONS_DESCRIPTION: &str = "List the agent's 20 most recently used subagent sessions, newest first, with their ID, label, cwd, model, read_only setting and last_used_secs_ago. Pass a session's ID to run as session_id to continue it.";
const READ_ONLY_DESCRIPTION: &str = "Reject what the agent asks permission for, unless it is to read or search (default false). An agent that acts without asking is not restricted. Fixed when the session is created";
const THINKING_DESCRIPTION: &str = "Thinking level, as named by the agent for the model; an unknown one fails with the levels it offers. Defaults to the agent's setting";

/// The ACP agent that a command starts.
#[derive(Debug, Clone)]
pub struct Agent {
  pub command: Vec<String>,
  /// The default model; none for the agent's own.
  pub model: Option<String>,
  pub sessions_dir: PathBuf,
}

impl Subagent for Agent {
  const NAME: &'static str = "acp";
  const THINKING_LEVELS: &'static [&'static str] = &[];

  fn descriptions(&self) -> Descriptions {
    let default = self.model.as_deref().unwrap_or("the agent's own");
    Descriptions {
      run: RUN_DESCRIPTION.to_owned(),
      list_models: LIST_MODELS_DESCRIPTION.to_owned(),
      list_sessions: LIST_SESSIONS_DESCRIPTION.to_owned(),
      compact: None,
      read_only: READ_ONLY_DESCRIPTION.to_owned(),
      model: format!(
        "Model ID (default {default}); see list_models. Fixed when the session is created"
      ),
      thinking: THINKING_DESCRIPTION.to_owned(),
    }
  }

  fn run(
    &self,
    call: &mut Call,
    input: RunInput,
  ) -> RunExecution {
    let session = match Session::open(self, &input) {
      Ok(session) => session,
      Err(error) => {
        return RunExecution {
          result: Err(RunFailure::Message(error)),
          session_id: None,
          context: None,
        };
      }
    };
    let mut conversation = Conversation {
      cwd: session.meta.cwd.clone(),
      session: session.meta.agent_session.clone(),
      model: session.meta.model.clone(),
      thinking: input.thinking,
      read_only: session.meta.read_only,
      prompt: Some(input.prompt),
      state: State::default(),
    };
    let settings = format!(
      "model={} thinking={} read_only={} cwd={}",
      conversation.model.as_deref().unwrap_or("default"),
      conversation.thinking.as_deref().unwrap_or("default"),
      conversation.read_only,
      conversation.cwd
    );
    let result = call.log_run(&session.dir, &settings, |call| {
      self.converse(call, &mut conversation)
    });
    RunExecution {
      result,
      session_id: session.finish(conversation.resumable()),
      context: None,
    }
  }

  fn list_models(
    &self,
    call: &mut Call,
  ) -> Value {
    let result = resolve_cwd(None).and_then(|cwd| {
      let mut conversation = Conversation {
        cwd: cwd.to_string_lossy().into_owned(),
        session: None,
        model: self.model.clone(),
        thinking: None,
        read_only: true,
        prompt: None,
        state: State::default(),
      };
      self.converse(call, &mut conversation)
    });
    match result {
      Ok(models) => tool_text(&models),
      Err(RunFailure::Aborted) => tool_error("list models failed: The operation was aborted"),
      Err(RunFailure::Message(error)) => tool_error(&format!("list models failed: {error}")),
    }
  }

  fn list_sessions(&self) -> Value {
    session::list(self)
  }
}

impl Agent {
  /// Starts the agent, holds the conversation and closes the agent.
  fn converse(
    &self,
    call: &mut Call,
    conversation: &mut Conversation,
  ) -> Result<String, RunFailure> {
    let Some((program, args)) = self.command.split_first() else {
      return Err(RunFailure::Message("no agent command".to_owned()));
    };
    let mut command = Command::new(program);
    command.args(args).current_dir(&conversation.cwd);
    let mut process = Process::spawn(&mut command, call)?;
    let commands = process.commands.as_ref();
    Conversation::start(commands);
    let end = drive(call, &mut process.child, |event| {
      [conversation.on_event(event, commands)]
    });
    match end {
      LoopEnd::Done => {
        process.close();
        let outcome = conversation.outcome();
        outcome.map_err(|error| RunFailure::Message(format!("agent failed: {error}")))
      }
      LoopEnd::Exited(status) => {
        let stderr = process.finish()?;
        let stderr = stderr.trim();
        let why = if stderr.is_empty() {
          "no response"
        } else {
          stderr
        };
        Err(RunFailure::Message(format!(
          "agent exited before it answered ({status}): {why}"
        )))
      }
      LoopEnd::Canceled => {
        if conversation.cancel(commands) {
          wait_for_the_end(call, conversation, &process);
        }
        process.close();
        Err(RunFailure::Aborted)
      }
      LoopEnd::Failed(error) => {
        process.close();
        Err(RunFailure::Message(error))
      }
    }
  }
}

/// Gives a canceled agent time to stop its commands and to answer the prompt.
fn wait_for_the_end(
  call: &Call,
  conversation: &mut Conversation,
  process: &Process,
) {
  let started = Instant::now();
  while let Some(left) = CANCEL_GRACE.checked_sub(started.elapsed()) {
    match call.inputs.recv_timeout(left) {
      Ok(WorkerInput::Event(event)) => {
        if let Step::Done = conversation.on_event(&event, process.commands.as_ref()) {
          return;
        }
      }
      Ok(WorkerInput::Cancel) => {}
      Ok(WorkerInput::StdoutEof) | Err(_) => return,
    }
  }
}

#[cfg(all(test, unix))]
mod tests {
  use std::io;
  use std::io::BufRead;
  use std::io::BufReader;
  use std::thread;

  use platform_rpc as rpc;
  use serde_json::json;

  use super::*;

  /// The result of a `run` tool call with a shell script as the agent.
  fn run(script: &str) -> anyhow::Result<Value> {
    let dir = tempfile::tempdir()?;
    let agent = Agent {
      command: vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()],
      model: None,
      sessions_dir: dir.path().join("sessions"),
    };
    let sessions = dir.path().join("sessions");
    let (server_in, mut client_out) = io::pipe()?;
    let (client_in, mut server_out) = io::pipe()?;
    let server = thread::spawn(move || {
      platform_subagent_mcp::serve(&agent, &sessions, server_in, &mut server_out)
    });
    let call = json!({"name": "run", "arguments": {"prompt": "hi", "cwd": dir.path()}});
    rpc::write(&mut client_out, &rpc::request(1, "tools/call", &call))?;
    let mut line = String::new();
    BufReader::new(client_in).read_line(&mut line)?;
    drop(client_out);
    match server.join() {
      Ok(result) => result?,
      Err(_) => anyhow::bail!("server thread failed"),
    }
    let response: Value = serde_json::from_str(&line)?;
    Ok(response["result"].clone())
  }

  #[test]
  fn returns_the_answer_and_closes_the_agent() -> anyhow::Result<()> {
    let result = run(
      r#"
read -r initialize
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
read -r open
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}'
read -r prompt
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"done"}}}}'
echo '{"jsonrpc":"2.0","id":5,"result":{"stopReason":"end_turn"}}'
cat > rest
"#,
    )?;
    assert_eq!(result["content"][0]["text"], "done");
    let session = result["content"][1]["text"].as_str().unwrap_or_default();
    assert!(session.starts_with("session_id: "), "{session}");
    Ok(())
  }

  #[test]
  fn reports_the_stderr_of_an_agent_that_exits() -> anyhow::Result<()> {
    let result = run("echo broken >&2; exit 3")?;
    assert_eq!(result["isError"], true);
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    assert!(text.contains("(exit status: 3): broken"), "{text}");
    assert_eq!(result["content"].as_array().map(Vec::len), Some(1));
    Ok(())
  }
}
