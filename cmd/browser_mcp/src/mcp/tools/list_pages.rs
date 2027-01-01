use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::target::TargetInfo;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;

use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::ToolOutput;

const TITLE_MAX_LENGTH: usize = 50;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ListPagesRequest {}

pub async fn list_pages(
  _tool_context: ToolContext,
  Parameters(ListPagesRequest {}): Parameters<ListPagesRequest>,
) -> anyhow::Result<ToolOutput> {
  Ok(ToolOutput::from_content(Vec::new()).with_pages())
}

// Shared with select_page, which reports the same list so the caller sees which
// page the call just selected.
pub(crate) async fn page_list(tool_context: &ToolContext) -> anyhow::Result<String> {
  let pages = tool_context.browser_pages().await?;

  if pages.is_empty() {
    return Ok("No pages found.".to_owned());
  }

  let targets = tool_context.target_infos().await?;
  let selected = tool_context.selected_page().await;
  let mut lines = vec!["## Pages".to_owned()];

  for (id, page) in pages {
    let marker = if Some(id) == selected {
      " [selected]"
    } else {
      ""
    };

    let label = label(&page, targets.get(page.target_id().inner())).await;
    lines.push(format!("{id}: {label}{marker}"));
  }

  Ok(lines.join("\n"))
}

async fn label(
  page: &Page,
  target: Option<&TargetInfo>,
) -> String {
  let url = page.url().await.ok().flatten().unwrap_or_default();
  let title = target
    .map(|target| target.title.as_str())
    .filter(|title| !title.trim().is_empty() && !is_placeholder_title(title, &url))
    .map(str::trim);

  match title {
    Some(title) => format!("{} ({url})", truncate(title)),
    None => url,
  }
}

fn is_placeholder_title(
  title: &str,
  url: &str,
) -> bool {
  if title == url {
    return true;
  }
  let Some(without_scheme) = url
    .strip_prefix("http://")
    .or_else(|| url.strip_prefix("https://"))
  else {
    return false;
  };
  title == without_scheme || title == without_scheme.trim_end_matches('/')
}

fn truncate(title: &str) -> String {
  if title.chars().count() <= TITLE_MAX_LENGTH {
    return title.to_owned();
  }

  let kept = title.chars().take(TITLE_MAX_LENGTH - 3).collect::<String>();

  format!("{kept}...")
}
