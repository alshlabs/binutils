use std::path::PathBuf;

use anyhow::Context;
use platform_self_update::UpgradeOptions;
use rmcp::ServiceExt;

use crate::browser::BrowserManager;
use crate::browser::BrowserOptions;
use crate::mcp::server::BrowserServer;
use crate::mcp::tool_context::ToolContext;

#[derive(Debug, clap::Args)]
pub struct StdioCommand {
  /// The browser to launch, instead of an installed Chrome or Chromium
  #[arg(long = "chrome-binary-path", env = "CHROME_BINARY_PATH")]
  chrome_binary_path: Option<PathBuf>,
  /// Launch the browser without a window
  #[arg(long = "headless")]
  headless: bool,
  /// Attach to the Chrome that is already running instead of launching one
  #[arg(long = "auto-connect", alias = "autoConnect")]
  auto_connect: bool,
}

pub fn main(args: StdioCommand) -> anyhow::Result<()> {
  std::thread::spawn(notify_update_available);
  tokio::runtime::Runtime::new()
    .context("start the async runtime")?
    .block_on(serve(args))
}

async fn serve(args: StdioCommand) -> anyhow::Result<()> {
  let tool_context = ToolContext::new(BrowserManager::new(BrowserOptions {
    chrome_binary_path: args.chrome_binary_path,
    headless: args.headless,
    auto_connect: args.auto_connect,
  }));

  let server = BrowserServer::new(tool_context)
    .serve(rmcp::transport::stdio())
    .await?;

  server.waiting().await?;
  Ok(())
}

fn notify_update_available() {
  let current_version = env!("CARGO_PKG_VERSION");
  match platform_self_update::check_for_update(&UpgradeOptions {
    bin_name: env!("CARGO_PKG_NAME"),
    current_version,
  }) {
    Ok(Some(latest)) => {
      eprintln!("Update available: {current_version} -> {latest}  (run `browser-mcp self-update`)");
    }
    Ok(None) => {}
    Err(err) => eprintln!("Update check failed: {err:#}"),
  }
}
