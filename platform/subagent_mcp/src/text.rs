use serde_json::Value;
use serde_json::json;

const SHORT_MAX_CHARS: usize = 200;

/// `text` on one line, cut to 200 characters.
#[must_use]
pub fn short_text(text: &str) -> String {
  let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
  if collapsed.chars().count() > SHORT_MAX_CHARS {
    let prefix: String = collapsed
      .chars()
      .take(SHORT_MAX_CHARS.saturating_sub(3))
      .collect();
    format!("{prefix}...")
  } else {
    collapsed
  }
}

#[must_use]
pub fn tool_text(text: &str) -> Value {
  json!({"content": [{"type": "text", "text": text}]})
}

#[must_use]
pub fn tool_error(text: &str) -> Value {
  json!({"content": [{"type": "text", "text": text}], "isError": true})
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn shortens_long_text() {
    let short = short_text(&"x".repeat(201));
    assert_eq!(short.chars().count(), 200);
    assert!(short.ends_with("..."));
  }
}
