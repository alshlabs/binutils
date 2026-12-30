use super::prompt;
use crate::EnvConfig;
use crate::platform::git;
use crate::platform::openai_api::OpenAIConversation;
use crate::platform::openai_api::OpenAIConversationOptions;

#[derive(Debug, clap::Parser)]
pub struct CommitCommand {
  /// The max lines per file before they will be truncated
  #[arg(short = 'l', long = "max-lines-per-file", default_value = "400")]
  pub max_lines_per_file: usize,

  #[arg(long = "reasoning-effort")]
  pub reasoning_effort: Option<String>,

  #[arg(long = "dry")]
  pub dry_run: bool,

  /// Skip pre-commit and commit-msg hooks (passes -n to git commit)
  #[arg(short = 'n')]
  pub no_verify: bool,

  #[command(flatten)]
  pub env: EnvConfig,
}

pub fn main(args: CommitCommand) -> anyhow::Result<()> {
  let diffs = crate::platform::git::get_staged_diff(args.max_lines_per_file)?;

  if diffs.is_empty() {
    println!("Nothing staged to commit");
    return Ok(());
  }

  let rendered = prompt::user(&diffs)?;

  println!("{}", rendered);

  let openai_api_url = args.env.api_url()?;
  let model = args.env.model_id.clone();

  let options = OpenAIConversationOptions {
    openai_api_url,
    openai_api_token: args.env.api_token(),
    model,
    system_prompt: Some(prompt::system().to_string()),
    reasoning_effort: args.reasoning_effort,
  };

  let mut conversation = OpenAIConversation::new(options);

  let response = conversation.submit(&rendered)?;
  println!("{}\n", response);

  if args.dry_run {
    println!("Skipping commit");
    return Ok(());
  }

  git::commit(&response, args.no_verify)?;

  Ok(())
}
