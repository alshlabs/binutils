//! Runs opencode, forwarding all arguments.
//!
//! The binary is downloaded from opencode's GitHub releases and kept in
//! `<PORTOBELLO_HOME>/opencode` (see `platform_binstore`). opencode's own
//! config and data stay in their normal locations.
//!
//! - `opencode [args...]` runs opencode, installing it first if needed.
//! - `opencode update [--force | --check]` updates it (or only checks). `upgrade` is the same, since
//!   opencode's own `upgrade` would install outside `PORTOBELLO_HOME`.
//! - `opencode self-update [--check]` updates this binary itself.

mod cmd;
mod release;

use std::ffi::OsString;
use std::process::Command;

use anyhow::Context;
use clap::Parser;
use platform_binstore::Store;
use platform_exec::exec;
use platform_self_update::SelfUpdateCommand;

use crate::cmd::update;

/// The only channel: stable GitHub releases.
pub const CHANNEL: &str = "latest";

#[derive(Debug, clap::Parser)]
#[command(disable_help_flag = true, disable_version_flag = true)]
pub struct OpencodeCommand {
  /// Arguments forwarded to opencode, or `update [--force | --check]` to update it
  #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
  args: Vec<OsString>,
}

fn main() -> anyhow::Result<()> {
  let args = OpencodeCommand::parse();
  if args.args.first().is_some_and(|arg| arg == "self-update") {
    return platform_self_update::main(
      env!("CARGO_PKG_NAME"),
      env!("CARGO_PKG_VERSION"),
      &SelfUpdateCommand::parse_from(&args.args),
    );
  }
  let store = Store::new("opencode", "opencode")?;

  if let Some(sub @ ("update" | "upgrade")) = args.args.first().and_then(|a| a.to_str()) {
    let update_args = update::OpencodeUpdateCommand::parse_from(
      std::iter::once(OsString::from(format!("opencode {sub}")))
        .chain(args.args[1..].iter().cloned()),
    );
    return update::main(&store, &update_args);
  }

  let version = match store.channel_version(CHANNEL)? {
    Some(version) if store.binary(&version).try_exists()? => version,
    _ => {
      let release = release::fetch()?;
      store.install(CHANNEL, &release, false)?;
      release.version
    }
  };

  let bin = store.binary(&version);
  let mut cmd = Command::new(&bin);
  // opencode's own updater would install a second copy outside PORTOBELLO_HOME
  cmd.args(&args.args).env("OPENCODE_DISABLE_AUTOUPDATE", "1");
  match exec(&mut cmd).with_context(|| format!("run {}", bin.display()))? {}
}
