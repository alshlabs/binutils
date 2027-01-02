//! Runs the Claude Code binary it ships with, forwarding all arguments and adding
//! environment variables.
//!
//! The wrapper adds one subcommand: `claude web` serves a web page for Claude Code on the first
//! free port from 7000, to this machine only. It runs Claude Code in the current folder without
//! permission checks, one process per chat, and stops them when it ends.
//!
//! The release archive holds everything, and works from any folder:
//!
//! ```text
//! bin/claude     (this binary)
//! lib/claude     (Claude Code)
//! ```
//!
//! User config stays where Claude Code keeps it, by default `~/.claude`.
//!
//! There is no `self-update`, and Claude Code's own updates are disabled: a new version is
//! installed by extracting its archive. The Claude Code version is set in `manifest.json`.

mod cmd;

use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use anyhow::Context;
use clap::Parser;
use platform_exec::exec;

use crate::cmd::web;

fn main() -> anyhow::Result<()> {
  // Not clap for Claude Code's own arguments: it drops a leading `--`, which has to reach it
  let args: Vec<OsString> = env::args_os().skip(1).collect();
  if is_web(&args) {
    return web::main(&web::ClaudeWebCommand::parse_from(args));
  }

  let claude = claude_path()?;
  let mut cmd = claude_command(&claude);
  cmd.args(args);
  match exec(&mut cmd).with_context(|| format!("run {}", claude.display()))? {}
}

fn claude_path() -> anyhow::Result<PathBuf> {
  let exe = dunce::canonicalize(env::current_exe()?)?;
  let root = exe
    .parent()
    .and_then(Path::parent)
    .with_context(|| format!("no install folder for {}", exe.display()))?;
  Ok(
    root
      .join("lib")
      .join(format!("claude{}", env::consts::EXE_SUFFIX)),
  )
}

fn claude_command(claude: &Path) -> Command {
  let mut cmd = Command::new(claude);
  cmd.env("DISABLE_UPDATES", "1");
  if env::var_os("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN").is_none() {
    cmd.env("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN", "1");
  }
  cmd
}

/// Only as the first argument: after an option it can be that option's value, or a prompt.
fn is_web(args: &[OsString]) -> bool {
  args.first().is_some_and(|arg| arg == "web")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn intercepts_web_only_as_the_first_argument() {
    let web = |args: &[&str]| is_web(&args.iter().map(OsString::from).collect::<Vec<_>>());
    assert!(web(&["web"]));
    assert!(web(&["web", "--help"]));
    for args in [
      &[][..],
      &["-p", "web"],
      &["--", "web"],
      &["--model", "x", "web"],
      &["website"],
      &["web page"],
    ] {
      assert!(!web(args), "{args:?}");
    }
  }
}
