//! `browser-mcp stdio` is an MCP server over stdio that lets agents drive Chrome and
//! Chromium-based browsers, a port of `chrome-devtools-mcp`.
//!
//! The browser is started on the first tool call that needs it and reused until the server
//! exits. `--auto-connect` attaches to the Chrome that is already running instead, through the
//! `DevToolsActivePort` file in its profile, and leaves it running.
//!
//! `stdio` prints a notice on stderr when a newer release exists. `self-update [--check]`
//! updates this binary itself.

mod browser;
mod cmd;
mod mcp;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

#[derive(Debug, clap::Parser)]
pub struct BrowserMcpCommand {
  #[command(subcommand)]
  command: BrowserMcpSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum BrowserMcpSubcommand {
  /// Serve MCP over stdin and stdout
  Stdio(cmd::stdio::StdioCommand),
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  match BrowserMcpCommand::parse().command {
    BrowserMcpSubcommand::Stdio(args) => cmd::stdio::main(args),
    BrowserMcpSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
  }
}
