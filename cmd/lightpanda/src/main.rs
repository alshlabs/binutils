//! Runs Lightpanda, forwarding all arguments.
//!
//! Binaries are downloaded from Lightpanda's GitHub releases and kept in
//! `<PORTOBELLO_HOME>/lightpanda` (see `platform_binstore`). Lightpanda's own
//! config, if any, stays where it puts it.
//!
//! - `lightpanda [args...]` runs lightpanda, installing the newest release first if needed.
//! - `lightpanda update [--force | --check]` updates it (or only checks). `upgrade` is the same.
//! - `lightpanda self-update [--check]` updates this binary itself.
//!
//! Only Linux and macOS are supported; Windows returns an error.

#[cfg(not(target_os = "windows"))]
mod cmd;
#[cfg(not(target_os = "windows"))]
mod release;

use std::ffi::OsString;
#[cfg(not(target_os = "windows"))]
use std::process::Command;

use clap::Parser;

/// The only channel: stable GitHub releases.
#[cfg(not(target_os = "windows"))]
pub const CHANNEL: &str = "latest";

#[derive(Debug, clap::Parser)]
#[command(disable_help_flag = true, disable_version_flag = true)]
#[cfg_attr(target_os = "windows", allow(dead_code))]
pub struct LightpandaCommand {
  /// Arguments forwarded to lightpanda, or `update [--force | --check]` to update it
  #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
  args: Vec<OsString>,
}

#[cfg(not(target_os = "windows"))]
fn main() -> anyhow::Result<()> {
  use anyhow::Context;
  use platform_binstore::Store;
  use platform_exec::exec;
  use platform_self_update::SelfUpdateCommand;

  use crate::cmd::update;

  let args = LightpandaCommand::parse();
  if args.args.first().is_some_and(|arg| arg == "self-update") {
    return platform_self_update::main(
      env!("CARGO_PKG_NAME"),
      env!("CARGO_PKG_VERSION"),
      &SelfUpdateCommand::parse_from(&args.args),
    );
  }

  let store = Store::new("lightpanda", "lightpanda")?;

  if let Some(sub @ ("update" | "upgrade")) = args.args.first().and_then(|a| a.to_str()) {
    let update_args = update::LightpandaUpdateCommand::parse_from(
      std::iter::once(OsString::from(format!("lightpanda {sub}")))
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
  cmd.args(&args.args);
  match exec(&mut cmd).with_context(|| format!("run {}", bin.display()))? {}
}

#[cfg(target_os = "windows")]
fn main() -> anyhow::Result<()> {
  LightpandaCommand::parse();
  anyhow::bail!("lightpanda is only supported on Linux and macOS")
}
