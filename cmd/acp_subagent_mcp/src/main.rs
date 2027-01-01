//! `acp-subagent-mcp <command> [args...]` is an MCP server over stdio that exposes tools for
//! delegating work to an [ACP](https://agentclientprotocol.com) agent: `run`, `list_models` and
//! `list_sessions`. The command starts the agent, e.g. `acp-subagent-mcp opencode acp`.
//! `acp-subagent-mcp self-update [--check]` updates this binary itself.
//!
//! `run` starts the agent in the session's folder, opens a new ACP session or resumes one, sets
//! its model and thinking level, sends the prompt, and streams tool calls as MCP progress
//! notifications. It returns the agent's last message followed by the session ID, then closes
//! the agent. The agent keeps the conversation; `~/.cache/acp/sessions/<id>/meta.json` records
//! the agent's command and session ID, `cwd`, `model`, `read_only` setting and a short label from
//! the first prompt. Sessions are locked while a run is active. Agents that can neither resume
//! nor load a session get a new one on every run, and no session ID is returned.
//!
//! Each run appends to the session's `log`: who started it, its settings, tool calls, streamed
//! text and thinking, and how it ended, with times in UTC. A starting server deletes the logs
//! that weren't written to for 7 days.
//!
//! Permission requests are allowed, or with `read_only` rejected unless they are for a read or
//! search. That only limits agents that ask.
//!
//! `list_models` opens a session to read the agent's model and thinking options.
//! `list_sessions` returns the agent's 20 most recently used sessions, newest first.
//!
//! `ACP_MODEL` sets the default model (default: the agent's own).
//!
//! When the client cancels a call or closes stdin, the agent is asked to cancel, then stopped if
//! it is still running after a grace period.

mod agent;
mod conversation;
mod session;

use std::ffi::OsString;
use std::io;
use std::path::Path;

use anyhow::Context;
use clap::Parser;
use platform_self_update::SelfUpdateCommand;

use crate::agent::Agent;

/// Serve an ACP agent to MCP clients as a subagent
#[derive(Debug, clap::Parser)]
#[command(
  args_conflicts_with_subcommands = true,
  disable_help_subcommand = true,
  arg_required_else_help = true
)]
pub struct AcpSubagentMcpCommand {
  #[command(subcommand)]
  command: Option<AcpSubagentMcpSubcommand>,

  /// The command that starts the ACP agent, e.g. `opencode acp`
  #[arg(trailing_var_arg = true, allow_hyphen_values = true, required = true)]
  agent: Vec<OsString>,
}

#[derive(Debug, clap::Subcommand)]
enum AcpSubagentMcpSubcommand {
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  let args = AcpSubagentMcpCommand::parse();
  if let Some(AcpSubagentMcpSubcommand::SelfUpdate(args)) = &args.command {
    return platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), args);
  }
  let (program, rest) = args.agent.split_first().context("no agent command")?;
  let mut command = vec![program_path(program)?];
  command.extend(rest.iter().map(|arg| arg.to_string_lossy().into_owned()));

  let run_dir = platform_subagent_mcp::run_dir("acp")?;
  let agent = Agent {
    command,
    model: std::env::var("ACP_MODEL")
      .ok()
      .filter(|model| !model.is_empty()),
    sessions_dir: run_dir.join("sessions"),
  };
  platform_subagent_mcp::serve(
    &agent,
    &agent.sessions_dir,
    io::stdin(),
    &mut io::stdout().lock(),
  )
}

/// A program given as a path is relative to this process, but runs in the session's folder.
fn program_path(program: &OsString) -> anyhow::Result<String> {
  let path = Path::new(program);
  if path.components().count() < 2 {
    return Ok(program.to_string_lossy().into_owned());
  }
  let path = std::path::absolute(path).with_context(|| format!("resolve {}", path.display()))?;
  Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_the_agent_command_or_self_update() -> anyhow::Result<()> {
    let parse = |args: &[&str]| {
      AcpSubagentMcpCommand::try_parse_from(["acp-subagent-mcp"].iter().chain(args))
    };
    for args in [
      &["opencode", "acp"][..],
      &["pi", "--mode", "acp"],
      &["agent", "self-update", "--check"],
      &["agent", "--help"],
    ] {
      let parsed = parse(args)?;
      assert!(parsed.command.is_none(), "{args:?}");
      assert_eq!(parsed.agent, args);
    }
    assert!(parse(&["self-update", "--check"])?.command.is_some());
    assert!(parse(&[]).is_err());
    Ok(())
  }

  #[test]
  fn resolves_only_programs_given_as_paths() -> anyhow::Result<()> {
    assert_eq!(program_path(&"opencode".into())?, "opencode");
    assert!(Path::new(&program_path(&"bin/agent".into())?).is_absolute());
    assert!(Path::new(&program_path(&"./agent".into())?).is_absolute());
    Ok(())
  }
}
