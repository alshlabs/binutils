mod internal;
mod v1_chat_completions_post;

pub use self::v1_chat_completions_post::v1_chat_completions_post;

#[derive(Clone)]
pub struct HandlerContext {
  pub sail_api_base: String,
  pub client: reqwest::Client,
  pub gap_threshold: std::time::Duration,
}
