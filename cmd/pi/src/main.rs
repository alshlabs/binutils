//! Runs the Pi binary it ships with, forwarding all arguments, with its update check turned
//! off.
//!
//! The wrapper adds two modes: `pi --mode acp`, an ACP agent over stdio, for editors, and
//! `pi --mode mcp`, an MCP server over stdio that lets other agents delegate tasks to Pi.
//!
//! The release archive holds everything, and works from any folder:
//!
//! ```text
//! bin/pi         (this binary)
//! lib/pi/        (Pi's release: its `pi` binary and the files it reads)
//! lib/acp/       (the Pi extensions `pi --mode acp` loads)
//! ```
//!
//! User config stays where Pi keeps it, by default `~/.pi/agent`.
//!
//! There is no `self-update`: a new version is installed by extracting its archive. The Pi
//! version is set in `pi_version`, and its checksums in `SHA256SUMS`.

mod cmd;
mod pi;

use std::env;
use std::ffi::OsString;
use std::iter;

use anyhow::Context;
use clap::Parser;
use platform_exec::exec;

use crate::cmd::acp;
use crate::cmd::mcp;

fn main() -> anyhow::Result<()> {
  // Not clap for Pi's own arguments: it drops a leading `--`, which has to reach Pi
  let args: Vec<OsString> = env::args_os().skip(1).collect();
  if let Some(rest) = mode_args(&args, "acp") {
    let args = iter::once(OsString::from("pi")).chain(rest);
    return acp::main(&acp::PiAcpCommand::parse_from(args));
  }
  if let Some(rest) = mode_args(&args, "mcp") {
    let args = iter::once(OsString::from("pi")).chain(rest);
    return mcp::main(&mcp::PiMcpCommand::parse_from(args));
  }

  let mut cmd = pi::pi_command(&pi::lib_dir()?);
  cmd.args(args);
  match exec(&mut cmd).with_context(|| format!("run {}", cmd.get_program().display()))? {}
}

/// The arguments besides `--mode <mode>`, or `None` when that is not among them.
fn mode_args(
  args: &[OsString],
  mode: &str,
) -> Option<Vec<OsString>> {
  let options = args.split(|arg| arg == "--").next()?;
  let at = options
    .windows(2)
    .position(|pair| pair == ["--mode", mode])?;
  let mut rest = args.to_vec();
  rest.drain(at..at + 2);
  Some(rest)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn intercepts_only_the_given_mode() {
    let acp =
      |args: &[&str]| mode_args(&args.iter().map(OsString::from).collect::<Vec<_>>(), "acp");
    assert_eq!(acp(&["--mode", "acp"]), Some(vec![]));
    assert_eq!(
      acp(&["--login", "--mode", "acp"]),
      Some(vec!["--login".into()])
    );
    for args in [
      &[][..],
      &["acp"],
      &["--mode"],
      &["--mode", "json", "acp"],
      &["--mode", "mcp"],
      &["--", "--mode", "acp"],
    ] {
      assert_eq!(acp(args), None, "{args:?}");
    }
  }
}
