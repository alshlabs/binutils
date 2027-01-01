use std::ffi::OsStr;
use std::path::PathBuf;

use anyhow::Context;
use platform_self_update::UpgradeOptions;
use rmcp::ServiceExt;

use crate::browser::BrowserManager;
use crate::browser::BrowserOptions;
use crate::browser::Channel;
use crate::browser::Viewport;
use crate::mcp::server::BrowserServer;
use crate::mcp::tool_context::ToolContext;

#[derive(Debug, clap::Args)]
#[allow(clippy::struct_excessive_bools)]
pub struct StdioCommand {
  /// Path to a custom Chrome executable. Defaults to `CHROME_BINARY_PATH` unless `--channel` is given, then to an installed Chrome
  #[arg(
    long = "chrome-binary-path",
    short = 'e',
    visible_alias = "executable-path",
    alias = "executablePath",
    conflicts_with_all = ["channel", "browser_url", "ws_endpoint", "auto_connect"]
  )]
  chrome_binary_path: Option<PathBuf>,
  /// Launch the browser without a window
  #[arg(long = "headless")]
  headless: bool,
  /// Attach to the Chrome that is already running instead of launching one
  #[arg(
    long = "auto-connect",
    alias = "autoConnect",
    conflicts_with_all = ["isolated", "chrome_binary_path"]
  )]
  auto_connect: bool,
  /// Chrome channel to launch, or whose running profile to attach to
  #[arg(
    long,
    value_enum,
    conflicts_with_all = ["chrome_binary_path", "browser_url", "ws_endpoint"]
  )]
  channel: Option<Channel>,
  /// Connect to a running Chrome at an `http://` or `https://` address, such as `http://127.0.0.1:9222`
  #[arg(
    long = "browser-url",
    short = 'u',
    alias = "browserUrl",
    value_parser = parse_browser_url,
    conflicts_with_all = ["channel", "chrome_binary_path", "ws_endpoint", "user_data_dir"]
  )]
  browser_url: Option<String>,
  /// Connect to a running Chrome at a ws:// or wss:// WebSocket endpoint
  #[arg(
    long = "ws-endpoint",
    short = 'w',
    alias = "wsEndpoint",
    value_parser = parse_ws_endpoint,
    conflicts_with_all = ["channel", "chrome_binary_path", "browser_url", "user_data_dir"]
  )]
  ws_endpoint: Option<String>,
  /// Use a temporary profile that is removed when the browser closes
  #[arg(long, conflicts_with_all = ["user_data_dir", "auto_connect"])]
  isolated: bool,
  /// Path to the Chrome profile folder. Default is $HOME/.cache/chrome-devtools-mcp/chrome-profile, with the channel appended unless it is stable
  #[arg(
    long = "user-data-dir",
    alias = "userDataDir",
    conflicts_with_all = ["browser_url", "ws_endpoint", "isolated"]
  )]
  user_data_dir: Option<PathBuf>,
  /// Proxy server for Chrome, passed as --proxy-server
  #[arg(long = "proxy-server", alias = "proxyServer")]
  proxy_server: Option<String>,
  /// Ignore errors for self-signed and expired certificates. Use with caution
  #[arg(long = "accept-insecure-certs", alias = "acceptInsecureCerts")]
  accept_insecure_certs: bool,
  /// Extra argument for Chrome, such as --no-sandbox. Can be repeated
  #[arg(long = "chrome-arg", alias = "chromeArg", allow_hyphen_values = true)]
  chrome_arg: Vec<String>,
  /// Default argument to leave out of Chrome, such as --disable-sync. Can be repeated
  #[arg(
    long = "ignore-default-chrome-arg",
    alias = "ignoreDefaultChromeArg",
    allow_hyphen_values = true
  )]
  ignore_default_chrome_arg: Vec<String>,
  /// Initial size of the first page, such as 1280x720
  #[arg(long, value_parser = parse_viewport)]
  viewport: Option<Viewport>,
  /// Block requests to URLs that match this Chrome `URLPattern`, such as `*://example.com/*`. Can be repeated
  #[arg(
    long = "blocked-url-pattern",
    alias = "blockedUrlPattern",
    conflicts_with = "allowed_url_pattern"
  )]
  blocked_url_pattern: Vec<String>,
  /// Allow requests only to URLs that match this Chrome `URLPattern`. Can be repeated
  #[arg(
    long = "allowed-url-pattern",
    alias = "allowedUrlPattern",
    conflicts_with = "blocked_url_pattern"
  )]
  allowed_url_pattern: Vec<String>,
}

pub fn main(args: StdioCommand) -> anyhow::Result<()> {
  std::thread::spawn(notify_update_available);
  let runtime = tokio::runtime::Runtime::new().context("start the async runtime")?;
  let result = runtime.block_on(serve(args));
  // Stdin is read on a blocking task that cannot be cancelled. Waiting for it
  // would hang after a signal while stdin is still open.
  runtime.shutdown_background();
  result
}

async fn serve(args: StdioCommand) -> anyhow::Result<()> {
  let tool_context = ToolContext::new(BrowserManager::new(BrowserOptions {
    chrome_binary_path: args.chrome_binary_path.or_else(|| {
      chrome_binary_from_env(
        args.channel,
        std::env::var_os("CHROME_BINARY_PATH").as_deref(),
      )
    }),
    channel: args.channel.unwrap_or_default(),
    headless: args.headless,
    auto_connect: args.auto_connect,
    browser_url: args.browser_url,
    ws_endpoint: args.ws_endpoint,
    isolated: args.isolated,
    user_data_dir: args.user_data_dir,
    proxy_server: args.proxy_server,
    accept_insecure_certs: args.accept_insecure_certs,
    chrome_args: args.chrome_arg,
    ignore_default_chrome_args: args.ignore_default_chrome_arg,
    viewport: args.viewport,
    blocked_url_patterns: args.blocked_url_pattern,
    allowed_url_patterns: args.allowed_url_pattern,
  }));

  let server = BrowserServer::new(tool_context.clone())
    .serve(rmcp::transport::stdio())
    .await?;

  let outcome = tokio::select! {
    result = server.waiting() => result.map(|_| ()).context("serve MCP over stdio"),
    result = shutdown_signal() => result,
  };

  let closed = tool_context.close().await.context("close the browser");
  outcome.and(closed)
}

// An explicit channel selects the installed Chrome, so the environment variable only applies without one.
fn chrome_binary_from_env(
  channel: Option<Channel>,
  env: Option<&OsStr>,
) -> Option<PathBuf> {
  match channel {
    Some(_) => None,
    None => env.map(PathBuf::from),
  }
}

// A launched browser is closed through Chrome, so its profile is saved, and an
// attached one is left running.
async fn shutdown_signal() -> anyhow::Result<()> {
  #[cfg(unix)]
  {
    use tokio::signal::unix::SignalKind;

    let mut terminate =
      tokio::signal::unix::signal(SignalKind::terminate()).context("listen for SIGTERM")?;
    tokio::select! {
      result = tokio::signal::ctrl_c() => result.context("listen for SIGINT")?,
      _ = terminate.recv() => {}
    }
  }

  #[cfg(not(unix))]
  tokio::signal::ctrl_c().await.context("listen for Ctrl+C")?;

  Ok(())
}

fn parse_viewport(raw: &str) -> Result<Viewport, String> {
  let invalid = || format!("invalid viewport '{raw}', expected WIDTHxHEIGHT such as 1280x720");
  let (width, height) = raw.split_once('x').ok_or_else(invalid)?;
  let width = width
    .parse::<u32>()
    .ok()
    .filter(|width| *width > 0)
    .ok_or_else(invalid)?;
  let height = height
    .parse::<u32>()
    .ok()
    .filter(|height| *height > 0)
    .ok_or_else(invalid)?;

  Ok(Viewport { width, height })
}

fn parse_browser_url(raw: &str) -> Result<String, String> {
  parse_endpoint(raw, &["http", "https"])
}

fn parse_ws_endpoint(raw: &str) -> Result<String, String> {
  parse_endpoint(raw, &["ws", "wss"])
}

fn parse_endpoint(
  raw: &str,
  schemes: &[&str],
) -> Result<String, String> {
  let scheme = raw
    .split_once("://")
    .map(|(scheme, _)| scheme.to_ascii_lowercase());
  match scheme {
    Some(scheme) if schemes.contains(&scheme.as_str()) => Ok(raw.to_owned()),
    _ => {
      let allowed = schemes
        .iter()
        .map(|scheme| format!("{scheme}://"))
        .collect::<Vec<_>>()
        .join(" or ");
      Err(format!("{raw} must start with {allowed}"))
    }
  }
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use std::ffi::OsStr;
  use std::path::PathBuf;

  use clap::Parser;

  use super::StdioCommand;
  use super::chrome_binary_from_env;
  use super::parse_browser_url;
  use super::parse_viewport;
  use super::parse_ws_endpoint;

  #[derive(Debug, clap::Parser)]
  struct TestCli {
    #[command(flatten)]
    args: StdioCommand,
  }

  fn parse(args: &[&str]) -> Result<StdioCommand, clap::Error> {
    TestCli::try_parse_from(std::iter::once("stdio").chain(args.iter().copied()))
      .map(|cli| cli.args)
  }

  #[test]
  fn conflicting_options_are_rejected_in_either_order() {
    let pairs: &[&[&str]] = &[
      &[
        "--chrome-binary-path",
        "/x",
        "--browser-url",
        "http://127.0.0.1:9222",
      ],
      &[
        "--browser-url",
        "http://127.0.0.1:9222",
        "--chrome-binary-path",
        "/x",
      ],
      &[
        "--channel",
        "beta",
        "--browser-url",
        "http://127.0.0.1:9222",
      ],
      &[
        "--channel",
        "beta",
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/x",
      ],
      &[
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/x",
        "--browser-url",
        "http://127.0.0.1:9222",
      ],
      &[
        "--user-data-dir",
        "/x",
        "--browser-url",
        "http://127.0.0.1:9222",
      ],
      &[
        "--user-data-dir",
        "/x",
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/x",
      ],
      &["--user-data-dir", "/x", "--isolated"],
      &["--isolated", "--user-data-dir", "/x"],
      &["--auto-connect", "--isolated"],
      &["--auto-connect", "--chrome-binary-path", "/x"],
      &["--channel", "beta", "--chrome-binary-path", "/x"],
      &["--chrome-binary-path", "/x", "--channel", "beta"],
      &[
        "--chrome-binary-path",
        "/x",
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/x",
      ],
      &[
        "--ws-endpoint",
        "ws://127.0.0.1:9222/devtools/browser/x",
        "--chrome-binary-path",
        "/x",
      ],
      &[
        "--blocked-url-pattern",
        "*://a/*",
        "--allowed-url-pattern",
        "*://b/*",
      ],
      &[
        "--allowed-url-pattern",
        "*://b/*",
        "--blocked-url-pattern",
        "*://a/*",
      ],
    ];

    for args in pairs {
      assert!(parse(args).is_err(), "{args:?} should conflict");
    }
  }

  #[test]
  fn compatible_options_parse() {
    let command = parse(&["--auto-connect", "--channel", "beta"]).unwrap();
    assert!(command.auto_connect);
    assert_eq!(command.channel, Some(crate::browser::Channel::Beta));

    assert!(
      parse(&[
        "--browser-url",
        "http://127.0.0.1:9222",
        "--accept-insecure-certs"
      ])
      .is_ok()
    );
  }

  #[test]
  fn aliases_match_upstream_names() {
    assert!(parse(&["--executablePath", "/x"]).is_ok());
    assert!(parse(&["--executable-path", "/x"]).is_ok());
    assert!(parse(&["-e", "/x"]).is_ok());
    assert!(parse(&["--autoConnect"]).is_ok());
    assert!(parse(&["--browserUrl", "http://127.0.0.1:9222"]).is_ok());
    assert!(parse(&["-u", "http://127.0.0.1:9222"]).is_ok());
    assert!(parse(&["-w", "ws://127.0.0.1:9222/devtools/browser/x"]).is_ok());
  }

  #[test]
  fn chrome_args_may_start_with_dashes() {
    let command = parse(&[
      "--chrome-arg",
      "--no-sandbox",
      "--ignore-default-chrome-arg",
      "--disable-sync",
    ])
    .unwrap();
    assert_eq!(command.chrome_arg, vec!["--no-sandbox".to_owned()]);
    assert_eq!(
      command.ignore_default_chrome_arg,
      vec!["--disable-sync".to_owned()]
    );
  }

  #[test]
  fn viewport_needs_two_positive_integers() {
    assert_eq!(
      parse_viewport("1280x720"),
      Ok(crate::browser::Viewport {
        width: 1280,
        height: 720
      })
    );
    for raw in ["1280", "0x720", "1280x0", "axb", "1280x720x1", "-1x720"] {
      assert!(parse_viewport(raw).is_err(), "{raw} should be rejected");
    }
  }

  #[test]
  fn environment_binary_path_yields_to_channel() {
    assert_eq!(
      chrome_binary_from_env(None, Some(OsStr::new("/env/chrome"))),
      Some(PathBuf::from("/env/chrome"))
    );
    assert_eq!(
      chrome_binary_from_env(
        Some(crate::browser::Channel::Beta),
        Some(OsStr::new("/env/chrome"))
      ),
      None
    );
    assert_eq!(chrome_binary_from_env(None, None), None);
  }

  #[test]
  fn endpoints_need_their_schemes() {
    assert!(parse_browser_url("http://127.0.0.1:9222").is_ok());
    assert!(parse_browser_url("HTTPS://example.test").is_ok());
    assert!(parse_browser_url("ws://127.0.0.1:9222").is_err());
    assert!(parse_browser_url("127.0.0.1:9222").is_err());

    assert!(parse_ws_endpoint("ws://127.0.0.1:9222/devtools/browser/x").is_ok());
    assert!(parse_ws_endpoint("wss://example.test/devtools/browser/x").is_ok());
    assert!(parse_ws_endpoint("http://127.0.0.1:9222").is_err());
  }
}
