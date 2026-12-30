//! `procplot exec -- <command>` runs a command and records its CPU, memory and disk usage over
//! time in a CSV file, `procplot.csv` in the current folder unless `--report` says otherwise.
//!
//! `procplot self-update [--check]` updates this binary itself.

mod cmd;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

/// Runs a command and records its resource usage in a CSV report
#[derive(Debug, clap::Parser)]
#[command(version)]
pub struct ProcplotCommand {
  #[command(subcommand)]
  command: ProcplotSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum ProcplotSubcommand {
  /// Spawn a process and record its resource usage
  #[command(visible_alias = "e")]
  Exec(cmd::exec::ExecCommand),
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
  /// Print the current version
  Version,
}

fn main() -> anyhow::Result<()> {
  match ProcplotCommand::parse().command {
    ProcplotSubcommand::Exec(args) => cmd::exec::main(&args),
    ProcplotSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
    ProcplotSubcommand::Version => {
      println!("{}", env!("CARGO_PKG_VERSION"));
      Ok(())
    }
  }
}
