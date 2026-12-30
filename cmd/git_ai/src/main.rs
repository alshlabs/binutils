//! `git-ai` (or `git ai`) writes commit messages and pull requests with a model behind an
//! OpenAI-compatible API.
//!
//! `commit` commits the staged changes with a generated Conventional Commit message.
//! `pull-request` pushes the current branch and opens or updates its pull request, through the
//! `gh` CLI for GitHub remotes and the Gitea API for others. `--dry` only prints the result.
//!
//! Both print a notice when a newer release exists. `self-update [--check]` updates this
//! binary itself.

mod cmd;
mod platform;

use std::thread;

use anyhow::Context;
use clap::Parser;
use platform_self_update::SelfUpdateCommand;
use platform_self_update::UpgradeOptions;

#[derive(Debug, clap::Parser)]
pub struct GitAiCommand {
  #[command(subcommand)]
  command: GitAiSubcommand,
}

#[derive(Debug, clap::Args)]
struct EnvConfig {
  /// Base URL for OpenAI-compatible API endpoints. Falls back to `OPENAI_BASE_URL`, then
  /// `OPENAI_API_BASE`
  #[arg(
    long = "openai-api-url",
    env = "GIT_AI_OPENAI_API_URL",
    hide_env_values = true
  )]
  openai_api_url: Option<String>,

  /// API token for the provider. Falls back to `OPENAI_API_KEY`
  #[arg(
    long = "openai-api-token",
    env = "GIT_AI_OPENAI_API_KEY",
    hide_env_values = true
  )]
  openai_api_token: Option<String>,

  /// Model ID to use (e.g., gpt-4o, deepseek-v4-flash)
  #[arg(long = "model", env = "GIT_AI_MODEL_ID", hide_env_values = true)]
  pub model_id: String,

  /// GitHub Personal Access Token
  #[arg(long = "gh-token", env = "GH_TOKEN", hide_env_values = true)]
  pub gh_token: Option<String>,

  /// Gitea Personal Access Token
  #[arg(long = "gitea-token", env = "GITEA_TOKEN", hide_env_values = true)]
  pub gitea_token: Option<String>,
}

// clap reads only one variable per argument
impl EnvConfig {
  fn api_url(&self) -> anyhow::Result<String> {
    self
      .openai_api_url
      .clone()
      .or_else(|| std::env::var("OPENAI_BASE_URL").ok())
      .or_else(|| std::env::var("OPENAI_API_BASE").ok())
      .context("No API URL, pass --openai-api-url or set OPENAI_BASE_URL")
  }

  fn api_token(&self) -> Option<String> {
    self
      .openai_api_token
      .clone()
      .or_else(|| std::env::var("OPENAI_API_KEY").ok())
  }
}

#[derive(Debug, clap::Subcommand)]
enum GitAiSubcommand {
  /// Create a commit with an automatically generated summary
  #[command(alias = "c")]
  Commit(cmd::commit::CommitCommand),
  /// Create a GitHub or Gitea PR with an automatically generated title and description
  #[command(alias = "pr")]
  PullRequest(cmd::pull_request::PullRequestCommand),
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  match GitAiCommand::parse().command {
    GitAiSubcommand::Commit(args) => with_update_notice(|| cmd::commit::main(args)),
    GitAiSubcommand::PullRequest(args) => with_update_notice(|| cmd::pull_request::main(args)),
    GitAiSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
  }
}

fn with_update_notice(run: impl FnOnce() -> anyhow::Result<()>) -> anyhow::Result<()> {
  let current_version = env!("CARGO_PKG_VERSION");
  let update = thread::spawn(move || {
    platform_self_update::check_for_update(&UpgradeOptions {
      bin_name: env!("CARGO_PKG_NAME"),
      current_version,
    })
  });

  run()?;

  // Being offline must not fail a command that already succeeded
  if let Ok(Ok(Some(version))) = update.join() {
    println!(
      "\n⚡ A new version of git-ai is available ({current_version} -> {version})\nRun `git-ai self-update` to install it"
    );
  }
  Ok(())
}
