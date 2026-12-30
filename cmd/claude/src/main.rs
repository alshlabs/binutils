//! Runs the Claude Code binary it ships with, forwarding all arguments and adding
//! environment variables.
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

use std::env;
use std::path::Path;
use std::process::Command;

use anyhow::Context;
use platform_exec::exec;

fn main() -> anyhow::Result<()> {
  let exe = dunce::canonicalize(env::current_exe()?)?;
  let claude = exe
    .parent()
    .and_then(Path::parent)
    .with_context(|| format!("no install folder for {}", exe.display()))?
    .join("lib")
    .join(format!("claude{}", env::consts::EXE_SUFFIX));

  let mut cmd = Command::new(&claude);
  // Not clap: it drops a leading `--`, which has to reach Claude Code
  cmd.args(env::args_os().skip(1)).env("DISABLE_UPDATES", "1");
  if env::var_os("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN").is_none() {
    cmd.env("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN", "1");
  }

  match exec(&mut cmd).with_context(|| format!("run {}", claude.display()))? {}
}
