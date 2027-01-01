use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;

use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::ToolOutput;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SelectPageRequest {
  #[schemars(
    description = "The ID of the page to select. Call list_pages to get available pages."
  )]
  pub page_id: f64,
  #[schemars(description = "Whether to focus the page and bring it to the top.")]
  pub bring_to_front: Option<bool>,
}

pub async fn select_page(
  tool_context: ToolContext,
  Parameters(SelectPageRequest {
    page_id,
    bring_to_front,
  }): Parameters<SelectPageRequest>,
) -> anyhow::Result<ToolOutput> {
  let page = tool_context.require_page(page_id).await?;

  tool_context.set_selected_page(page_id).await;

  if bring_to_front.unwrap_or(false) {
    page.bring_to_front().await?;
  }

  Ok(ToolOutput::from_content(Vec::new()).with_pages())
}
