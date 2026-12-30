use anyhow::Context;
use platform_self_update::UpgradeOptions;
use uhttp::Request;
use uhttp::Response;
use uhttp::Router;

use super::handlers::HandlerContext;
use super::handlers::v1_chat_completions_post;

#[derive(Debug, clap::Args)]
pub struct ServeCommand {
  /// Base URL of the Sail API
  #[arg(
    long,
    env = "SAIL_API_BASE",
    default_value = "https://api.sailresearch.com/v1"
  )]
  pub sail_api_base: String,

  /// Address to listen on
  #[arg(long, env = "SAIL_PROXY_ADDRESS", default_value = "0.0.0.0:9090")]
  pub address: String,

  /// Gaps between streamed deltas longer than this many seconds are counted in the request summary log
  #[arg(long, env = "SAIL_PROXY_GAP_THRESHOLD", default_value_t = 5)]
  pub gap_threshold: u64,
}

pub fn main(args: &ServeCommand) -> anyhow::Result<()> {
  let logs = tracing_subscriber::fmt()
    .with_env_filter(
      tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
    )
    .with_target(false)
    .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()));
  // journald sets JOURNAL_STREAM and timestamps each line itself.
  if std::env::var_os("JOURNAL_STREAM").is_some() {
    logs.without_time().init();
  } else {
    logs.init();
  }
  notify_update_available();

  tokio::runtime::Runtime::new()
    .context("start the async runtime")?
    .block_on(serve(args))
}

async fn serve(args: &ServeCommand) -> anyhow::Result<()> {
  let ctx = HandlerContext {
    client: reqwest::Client::new(),
    sail_api_base: args.sail_api_base.clone(),
    gap_threshold: std::time::Duration::from_secs(args.gap_threshold),
  };

  let mut app = Router::<HandlerContext>::new(ctx);

  app.any(
    "/health",
    async |_req: Request, res: Response, _ctx: HandlerContext| res.status(200).empty(),
  );
  app.post("/v1/chat/completions", v1_chat_completions_post);

  println!("Serving on {}", args.address);
  uhttp::Server::builder()
    .handler(app.handler())
    .listen(&args.address)
    .await
    .with_context(|| format!("listen on {}", args.address))?;

  Ok(())
}

fn notify_update_available() {
  let current_version = env!("CARGO_PKG_VERSION");
  let options = UpgradeOptions {
    bin_name: env!("CARGO_PKG_NAME"),
    current_version,
  };

  match platform_self_update::check_for_update(&options) {
    Ok(Some(new_version)) => println!(
      "⚡ Update available: {current_version} -> {new_version}  (run `sail-proxy-rs self-update`)"
    ),
    Ok(None) => {}
    Err(err) => eprintln!("Update check failed: {err:#}"),
  }
}
