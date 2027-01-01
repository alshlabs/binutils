use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;

use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::ToolOutput;
use crate::mcp::tools::keys::dispatch;
use crate::mcp::tools::keys::parse_key;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PressKeyRequest {
  #[schemars(description = "Targets a specific page by ID.")]
  pub page_id: f64,
  #[schemars(
    description = "A key or a combination (e.g., \"Enter\", \"Control+A\", \"Control++\", \"Control+Shift+R\"). Modifiers: Control, Shift, Alt, Meta"
  )]
  pub key: String,
  #[schemars(description = "Whether to include a snapshot in the response. Default is false.")]
  pub include_snapshot: Option<bool>,
}

pub async fn press_key(
  tool_context: ToolContext,
  Parameters(PressKeyRequest {
    page_id,
    key,
    include_snapshot,
  }): Parameters<PressKeyRequest>,
) -> anyhow::Result<ToolOutput> {
  let tokens = parse_key(&key).map_err(anyhow::Error::msg)?;

  let page = tool_context.require_page(page_id).await?;

  dispatch(&page, &tokens).await.map_err(anyhow::Error::msg)?;

  Ok(
    ToolOutput::text(format!("Successfully pressed key: {key}"))
      .with_snapshot(include_snapshot.unwrap_or(false)),
  )
}
