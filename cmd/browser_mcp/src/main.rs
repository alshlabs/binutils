//! `browser-mcp stdio` is an MCP server over stdio that lets agents drive Chrome and
//! Chromium-based browsers, a port of `chrome-devtools-mcp`.
//!
//! The browser is started on the first tool call that needs it and reused until the server
//! exits, or until it stops, when the next call starts a new one. Launched browsers use the
//! profile folder of upstream, or `--isolated` or `--user-data-dir`, and are closed when the
//! server exits. `--auto-connect` attaches to the Chrome that is already running, through the
//! `DevToolsActivePort` file in its profile, and `--browser-url` and `--ws-endpoint` attach to a
//! browser started with remote debugging. Attached browsers are left running.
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
  Stdio(Box<cmd::stdio::StdioCommand>),
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  match BrowserMcpCommand::parse().command {
    BrowserMcpSubcommand::Stdio(args) => cmd::stdio::main(*args),
    BrowserMcpSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
  }
}
