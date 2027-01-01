use std::time::Duration;

use chromiumoxide::cdp::browser_protocol::accessibility::AxNode;
use chromiumoxide::cdp::browser_protocol::accessibility::AxValue;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;

use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::ToolOutput;
use crate::mcp::tools::take_snapshot::accessibility_tree;

const DEFAULT_TIMEOUT: Duration = Duration::from_millis(5000);
const POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct WaitForRequest {
  #[schemars(description = "Targets a specific page by ID.")]
  pub page_id: f64,
  #[schemars(
    description = "Non-empty list of texts. Resolves when any value appears on the page."
  )]
  pub text: Vec<String>,
  #[schemars(
    description = "Maximum wait time in milliseconds. If set to 0, the default timeout will be used."
  )]
  pub timeout: Option<i64>,
}

pub async fn wait_for(
  tool_context: ToolContext,
  Parameters(WaitForRequest {
    page_id,
    text,
    timeout,
  }): Parameters<WaitForRequest>,
) -> anyhow::Result<ToolOutput> {
  let page = tool_context.require_page(page_id).await?;

  let text: Vec<String> = text.into_iter().filter(|value| !value.is_empty()).collect();
  if text.is_empty() {
    anyhow::bail!("At least one non-empty text is required.");
  }

  let timeout = timeout
    .filter(|millis| *millis > 0)
    .map_or(DEFAULT_TIMEOUT, |millis| {
      Duration::from_millis(millis.unsigned_abs())
    });
  let deadline = tokio::time::Instant::now() + timeout;

  loop {
    let nodes = accessibility_tree(&page).await?;

    if find_match(&nodes, &text) {
      let text = format!(
        "Element matching one of {} found.",
        serde_json::Value::from(text)
      );
      return Ok(ToolOutput::text(text).with_snapshot(true));
    }

    if tokio::time::Instant::now() >= deadline {
      anyhow::bail!(
        "Timed out after {}ms waiting for text {} to appear on the page.",
        timeout.as_millis(),
        serde_json::Value::from(text)
      );
    }

    let next = (tokio::time::Instant::now() + POLL_INTERVAL).min(deadline);
    tokio::time::sleep_until(next).await;
  }
}

fn find_match(
  nodes: &[AxNode],
  text: &[String],
) -> bool {
  nodes.iter().filter(|node| !node.ignored).any(|node| {
    let name = text_of(node.name.as_ref());
    let value = text_of(node.value.as_ref());
    text.iter().any(|needle| {
      name
        .as_deref()
        .is_some_and(|name| name.contains(needle.as_str()))
        || value
          .as_deref()
          .is_some_and(|value| value.contains(needle.as_str()))
    })
  })
}

fn text_of(value: Option<&AxValue>) -> Option<String> {
  match value?.value.as_ref()? {
    serde_json::Value::String(text) => Some(text.clone()),
    _ => None,
  }
}
