use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;

use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::ToolOutput;

pub const CLOSE_PAGE_ERROR: &str = "The last open page cannot be closed";

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ClosePageRequest {
  #[schemars(description = "The ID of the page to close. Call list_pages to list pages.")]
  pub page_id: f64,
}

pub async fn close_page(
  tool_context: ToolContext,
  Parameters(ClosePageRequest { page_id }): Parameters<ClosePageRequest>,
) -> anyhow::Result<ToolOutput> {
  let page = tool_context.require_page(page_id).await?;

  if tool_context.page_count().await <= 1 {
    return Ok(ToolOutput::text(CLOSE_PAGE_ERROR));
  }

  let target_id = page.target_id().clone();

  page.close().await?;

  tool_context.drop_page_by_target(&target_id).await;

  Ok(ToolOutput::text(format!("Closed page {page_id}")))
}
