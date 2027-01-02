//! `bento serve` is an HTTP server on `127.0.0.1:8080` for the files in `src/cmd/serve/web`.
//! Unknown paths get its `index.html`. Release builds embed the files, debug builds read them
//! from the source folder on each request. TypeScript and SCSS are transpiled on request.
//!
//! `self-update [--check]` updates this binary itself.

mod cmd;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

#[derive(Debug, clap::Parser)]
pub struct BentoCommand {
  #[command(subcommand)]
  command: BentoSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum BentoSubcommand {
  /// Serve the web page on <http://127.0.0.1:8080>
  Serve,
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  match BentoCommand::parse().command {
    BentoSubcommand::Serve => cmd::serve::main(),
    BentoSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
  }
}
