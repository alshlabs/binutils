use std::process::Command;

use anyhow::Context;

use crate::CargoXfmtCommand;
use crate::platform::RustfmtToml;

pub fn cargo_fmt(args: &CargoXfmtCommand) -> anyhow::Result<i32> {
  let cwd = std::env::current_dir().context("find the current folder")?;
  let config = RustfmtToml::find(&cwd)?;

  let mut parts = args.additional_args.splitn(2, |arg| arg == "--");
  let cargo_args = parts.next().unwrap_or_default();
  let rustfmt_args = parts.next().unwrap_or_default();

  let mut cmd = Command::new("cargo");
  cmd.arg("fmt");
  if args.check {
    cmd.arg("--check");
  }
  cmd
    .args(cargo_args)
    .arg("--")
    .args(config.args())
    .args(rustfmt_args);

  let _hidden = (!args.preserve_config).then(|| config.hide()).transpose()?;
  let status = cmd.status().context("run cargo fmt")?;
  Ok(status.code().unwrap_or(1))
}
