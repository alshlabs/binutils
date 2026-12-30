//! `cargo xfmt` runs `cargo fmt` with the options in `rustfmt.toml`, including unstable ones,
//! on the stable toolchain.
//!
//! Stable rustfmt refuses unstable options in a config file but takes them as `--config`
//! arguments, so the file is turned into arguments and renamed to `_rustfmt.toml` while
//! rustfmt runs. `--stdin` and `--file` run `rustfmt` instead of `cargo fmt`.
//!
//! `cargo xfmt self-update [--check]` updates this binary itself.

mod exec;
mod platform;

use std::path::PathBuf;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

#[derive(Debug, clap::Parser)]
#[command(args_conflicts_with_subcommands = true)]
pub struct CargoXfmtCommand {
  #[command(subcommand)]
  command: Option<CargoXfmtSubcommand>,

  /// Accepted for compatibility and ignored, the config is always found from the current folder
  #[arg(short = 'c', long = "config")]
  config: Option<PathBuf>,

  /// Only check formatting
  #[arg(long = "check")]
  check: bool,

  /// Do not rename config to hide it
  #[arg(long = "preserve-config")]
  preserve_config: bool,

  /// Read source code from stdin and write formatted output to stdout
  #[arg(long = "stdin")]
  stdin: bool,

  /// Format only this file, can be repeated
  #[arg(short = 'f', long = "file")]
  files: Vec<PathBuf>,

  /// Arguments forwarded to cargo fmt, or to rustfmt with --stdin or --file
  #[arg(raw = true)]
  additional_args: Vec<String>,
}

#[derive(Debug, clap::Subcommand)]
enum CargoXfmtSubcommand {
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  let mut args: Vec<_> = std::env::args_os().collect();
  // `cargo xfmt` runs `cargo-xfmt xfmt`
  if args.get(1).is_some_and(|arg| arg == "xfmt") {
    args.remove(1);
  }
  let args = CargoXfmtCommand::parse_from(args);

  if let Some(CargoXfmtSubcommand::SelfUpdate(args)) = &args.command {
    return platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), args);
  }

  let code = if args.stdin {
    exec::rustfmt_stdio(&args)?
  } else if !args.files.is_empty() {
    exec::rustfmt(&args)?
  } else {
    exec::cargo_fmt(&args)?
  };
  std::process::exit(code)
}
