use chromiumoxide::cdp::js_protocol::runtime::ExceptionDetails;
use chromiumoxide::cdp::js_protocol::runtime::RemoteObject;
use rmcp::model::CallToolResult;
use rmcp::model::ContentBlock;
use rmcp::schemars;

pub type Descriptions = &'static [(&'static str, &'static str, &'static str)];
pub type ItemDescriptions = &'static [(&'static str, &'static str, &'static str)];
pub type NumericBounds = &'static [(&'static str, &'static str, Option<i64>, Option<i64>, bool)];
pub type MinItems = &'static [(&'static str, &'static str, u64)];

pub const DESCRIPTIONS: Descriptions = &[];

pub const ITEM_DESCRIPTIONS: ItemDescriptions = &[
  (
    "evaluate_script",
    "args",
    "The uid of an element on the page from the page content snapshot",
  ),
  ("fill_form", "elements", "An element to fill out"),
];

pub const NUMERIC_BOUNDS: NumericBounds = &[
  ("emulate", "cpuThrottlingRate", Some(1), Some(20), false),
  (
    "get_css_styles",
    "pageSize",
    None,
    Some(9_007_199_254_740_991),
    true,
  ),
  (
    "get_css_styles",
    "pageIdx",
    Some(0),
    Some(9_007_199_254_740_991),
    false,
  ),
  (
    "list_console_messages",
    "pageSize",
    None,
    Some(9_007_199_254_740_991),
    true,
  ),
  (
    "list_console_messages",
    "pageIdx",
    Some(0),
    Some(9_007_199_254_740_991),
    false,
  ),
  (
    "list_network_requests",
    "pageSize",
    None,
    Some(9_007_199_254_740_991),
    true,
  ),
  (
    "list_network_requests",
    "pageIdx",
    Some(0),
    Some(9_007_199_254_740_991),
    false,
  ),
  (
    "navigate_page",
    "timeout",
    Some(-9_007_199_254_740_991),
    Some(9_007_199_254_740_991),
    false,
  ),
  (
    "new_page",
    "timeout",
    Some(-9_007_199_254_740_991),
    Some(9_007_199_254_740_991),
    false,
  ),
  (
    "wait_for",
    "timeout",
    Some(-9_007_199_254_740_991),
    Some(9_007_199_254_740_991),
    false,
  ),
  ("take_screenshot", "quality", Some(0), Some(100), false),
];

pub const MIN_ITEMS: MinItems = &[("upload_file", "filePaths", 1), ("wait_for", "text", 1)];

#[derive(Debug, Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
pub enum DialogAction {
  #[serde(rename = "accept")]
  Accept,
  #[serde(rename = "dismiss")]
  Dismiss,
}

#[derive(Debug, Clone, Copy, serde::Deserialize, schemars::JsonSchema)]
pub enum NavigationType {
  #[serde(rename = "url")]
  Url,
  #[serde(rename = "back")]
  Back,
  #[serde(rename = "forward")]
  Forward,
  #[serde(rename = "reload")]
  Reload,
}

#[derive(Debug, Default)]
pub struct ToolOutput {
  pub content: Vec<ContentBlock>,
  pub include_pages: bool,
  pub include_snapshot: bool,
}

impl ToolOutput {
  pub fn text(text: impl Into<String>) -> Self {
    Self {
      content: vec![ContentBlock::text(text)],
      ..Self::default()
    }
  }

  pub fn from_content(content: Vec<ContentBlock>) -> Self {
    Self {
      content,
      ..Self::default()
    }
  }

  pub fn with_pages(mut self) -> Self {
    self.include_pages = true;
    self
  }

  pub fn with_snapshot(
    mut self,
    include: bool,
  ) -> Self {
    self.include_snapshot = include;
    self
  }
}

#[derive(Debug, Default)]
pub struct ResponseParts {
  pub restart_notice: Option<String>,
  pub content: Vec<ContentBlock>,
  pub is_error: bool,
  pub dialog: Option<String>,
  pub pages: Option<Result<String, String>>,
  pub snapshot: Option<Result<String, String>>,
  pub console_errors: Option<String>,
}

pub fn assemble_response(parts: ResponseParts) -> CallToolResult {
  let mut content = Vec::new();
  let mut is_error = parts.is_error;

  if let Some(notice) = parts.restart_notice {
    content.push(ContentBlock::text(notice));
  }
  content.extend(parts.content);

  if let Some(dialog) = parts.dialog {
    content.push(ContentBlock::text(dialog));
  }

  for part in [parts.pages, parts.snapshot].into_iter().flatten() {
    match part {
      Ok(text) => content.push(ContentBlock::text(text)),
      Err(text) => {
        is_error = true;
        content.push(ContentBlock::text(text));
      }
    }
  }

  if let Some(errors) = parts.console_errors {
    content.push(ContentBlock::text(errors));
  }

  if is_error {
    CallToolResult::error(content)
  } else {
    CallToolResult::success(content)
  }
}

pub fn error_text(error: &anyhow::Error) -> String {
  let mut text = error.to_string();
  let mut last = text.clone();
  for cause in error.chain().skip(1) {
    let cause = cause.to_string();
    if cause == last {
      continue;
    }
    text.push_str("\nCause: ");
    text.push_str(&cause);
    last = cause;
  }
  text
}

pub fn exception_reason(exception: &ExceptionDetails) -> String {
  exception
    .exception
    .as_ref()
    .and_then(thrown_text)
    .unwrap_or_else(|| exception.text.clone())
}

fn thrown_text(object: &RemoteObject) -> Option<String> {
  match (&object.description, &object.value) {
    (Some(description), _) => Some(description.clone()),
    (None, Some(serde_json::Value::String(text))) => Some(text.clone()),
    (None, Some(value)) => Some(value.to_string()),
    (None, None) => None,
  }
}

/// An ID that a JSON client sent as a float.
pub fn whole_number(id: f64) -> Option<u64> {
  format!("{id}").parse().ok()
}

/// The slice of a list that one page shows. An invalid page number falls back to the first page.
pub struct PageWindow {
  pub start: usize,
  pub end: usize,
  pub current_page: usize,
  pub total_pages: usize,
  pub invalid_page: bool,
}

impl PageWindow {
  pub fn new(
    len: usize,
    page_size: i64,
    page_idx: Option<i64>,
  ) -> Self {
    let page_size = usize::try_from(page_size.max(1)).unwrap_or(usize::MAX);
    let total_pages = len.div_ceil(page_size).max(1);
    let requested = usize::try_from(page_idx.unwrap_or(0))
      .ok()
      .filter(|page| *page < total_pages);
    let current_page = requested.unwrap_or(0);
    let start = current_page.saturating_mul(page_size).min(len);
    Self {
      start,
      end: start.saturating_add(page_size).min(len),
      current_page,
      total_pages,
      invalid_page: requested.is_none(),
    }
  }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use chromiumoxide::cdp::js_protocol::runtime::ExceptionDetails;
  use rmcp::model::ContentBlock;
  use serde_json::json;

  use super::PageWindow;
  use super::ResponseParts;
  use super::assemble_response;
  use super::exception_reason;

  fn reason(exception: serde_json::Value) -> String {
    let details: ExceptionDetails = serde_json::from_value(exception).unwrap();
    exception_reason(&details)
  }

  #[test]
  fn exception_reason_uses_the_description_of_an_error() {
    let text = reason(json!({
      "exceptionId": 1,
      "text": "Uncaught",
      "lineNumber": 0,
      "columnNumber": 0,
      "exception": {
        "type": "object",
        "subtype": "error",
        "className": "Error",
        "description": "Error: boom\n    at <anonymous>:1:7"
      }
    }));
    assert_eq!(text, "Error: boom\n    at <anonymous>:1:7");
  }

  #[test]
  fn exception_reason_uses_the_value_of_a_thrown_string() {
    let text = reason(json!({
      "exceptionId": 1,
      "text": "Uncaught",
      "lineNumber": 0,
      "columnNumber": 0,
      "exception": { "type": "string", "value": "boom" }
    }));
    assert_eq!(text, "boom");
  }

  #[test]
  fn exception_reason_serializes_the_value_of_a_thrown_object() {
    let text = reason(json!({
      "exceptionId": 1,
      "text": "Uncaught",
      "lineNumber": 0,
      "columnNumber": 0,
      "exception": { "type": "object", "value": { "code": 1 } }
    }));
    assert_eq!(text, r#"{"code":1}"#);
  }

  #[test]
  fn exception_reason_falls_back_to_the_exception_text() {
    let text = reason(json!({
      "exceptionId": 1,
      "text": "Uncaught",
      "lineNumber": 0,
      "columnNumber": 0
    }));
    assert_eq!(text, "Uncaught");
  }

  #[test]
  fn windows_cover_the_list_and_invalid_pages_show_the_first() {
    let window = |len, size, idx| {
      let window = PageWindow::new(len, size, idx);
      (window.start, window.end, window.invalid_page)
    };
    assert_eq!(window(25, 10, None), (0, 10, false));
    assert_eq!(window(25, 10, Some(2)), (20, 25, false));
    assert_eq!(window(25, 10, Some(3)), (0, 10, true));
    assert_eq!(window(25, 10, Some(-1)), (0, 10, true));
    assert_eq!(window(0, 10, None), (0, 0, false));
    assert_eq!(window(3, 0, Some(1)), (1, 2, false));
    assert_eq!(window(3, i64::MAX, None), (0, 3, false));
  }
  #[test]
  fn response_parts_are_ordered_and_snapshot_failure_is_an_error() {
    let result = assemble_response(ResponseParts {
      restart_notice: Some("notice".to_owned()),
      content: vec![ContentBlock::text("own")],
      is_error: false,
      dialog: Some("dialog".to_owned()),
      pages: Some(Ok("pages".to_owned())),
      snapshot: Some(Err("snapshot error".to_owned())),
      console_errors: Some("errors".to_owned()),
    });
    let texts: Vec<_> = result
      .content
      .iter()
      .filter_map(|block| match block {
        ContentBlock::Text(text) => Some(text.text.as_str()),
        _ => None,
      })
      .collect();
    assert_eq!(
      texts,
      vec![
        "notice",
        "own",
        "dialog",
        "pages",
        "snapshot error",
        "errors"
      ]
    );
    assert_eq!(result.is_error, Some(true));

    let error_result = assemble_response(ResponseParts {
      content: vec![ContentBlock::text("failed")],
      is_error: true,
      dialog: Some("open dialog".to_owned()),
      ..ResponseParts::default()
    });
    assert_eq!(error_result.is_error, Some(true));
    assert_eq!(error_result.content.len(), 2);

    let own_and_snapshot = assemble_response(ResponseParts {
      content: vec![ContentBlock::text("tool succeeded")],
      snapshot: Some(Err("snapshot failed".to_owned())),
      ..ResponseParts::default()
    });
    assert_eq!(own_and_snapshot.is_error, Some(true));
    assert_eq!(own_and_snapshot.content.len(), 2);
    assert_eq!(
      own_and_snapshot.content[0].as_text().unwrap().text,
      "tool succeeded"
    );
    assert_eq!(
      own_and_snapshot.content[1].as_text().unwrap().text,
      "snapshot failed"
    );
  }
}
