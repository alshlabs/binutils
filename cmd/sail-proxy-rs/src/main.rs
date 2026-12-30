//! `sail-proxy-rs serve` is an `OpenAI` Chat Completions proxy for Sail Research, including its
//! background-only `flex` tier.
//!
//! It submits `/v1/chat/completions` requests to Sail's Responses API with the options given
//! in the model name (`<model>?tier=flex&mode=background&lora=<name>`), polls background jobs
//! until they finish, and streams the result back when asked to. Clients authenticate with
//! their own Sail API key, which is forwarded and never logged.
//!
//! `serve` prints a notice when a newer release exists. `self-update [--check]` updates this
//! binary itself.

mod cmd;
mod platform;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

#[derive(Debug, clap::Parser)]
#[command(version)]
pub struct SailProxyRsCommand {
  #[command(subcommand)]
  command: SailProxyRsSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum SailProxyRsSubcommand {
  /// Serve the proxy
  Serve(cmd::serve::ServeCommand),
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  match SailProxyRsCommand::parse().command {
    SailProxyRsSubcommand::Serve(args) => cmd::serve::main(&args),
    SailProxyRsSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
  }
}
