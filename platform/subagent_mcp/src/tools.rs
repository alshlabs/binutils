use serde_json::Value;
use serde_json::json;

/// The parts of the tool descriptions that depend on the agent.
pub struct Descriptions {
  pub run: String,
  pub list_models: String,
  pub list_sessions: String,
  /// The parameters of `run`.
  pub read_only: String,
  pub model: String,
  pub thinking: String,
}

/// The `tools/list` result.
pub(crate) fn tools_list(
  name: &str,
  thinking_levels: &[&str],
  about: &Descriptions,
) -> Value {
  let mut thinking = json!({"description": about.thinking, "type": "string"});
  if !thinking_levels.is_empty() {
    thinking["enum"] = json!(thinking_levels);
  }
  json!({
    "tools": [
      {
        "name": "run",
        "title": format!("Run {name}"),
        "description": about.run,
        "inputSchema": {
          "$schema": "http://json-schema.org/draft-07/schema#",
          "type": "object",
          "properties": {
            "prompt": {
              "type": "string",
              "minLength": 1,
              "description": format!("Self-contained task for {name}"),
            },
            "session_id": {
              "description": "Session ID to continue; omit to start a new session",
              "type": "string",
              "pattern": "^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$",
            },
            "cwd": {
              "description": "Absolute working directory; defaults to the project. Fixed when the session is created",
              "type": "string",
            },
            "read_only": {"description": about.read_only, "type": "boolean"},
            "model": {
              "description": about.model,
              "type": "string",
              "pattern": "^[^-\\s]\\S*$",
            },
            "thinking": thinking,
          },
          "required": ["prompt"],
        },
        "annotations": {
          "readOnlyHint": false,
          "destructiveHint": true,
          "openWorldHint": true,
        },
        "execution": {"taskSupport": "forbidden"},
      },
      {
        "name": "list_models",
        "title": format!("List {name} models"),
        "description": about.list_models,
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": true},
        "execution": {"taskSupport": "forbidden"},
      },
      {
        "name": "list_sessions",
        "title": format!("List {name} sessions"),
        "description": about.list_sessions,
        "inputSchema": {"type": "object", "properties": {}},
        "annotations": {"readOnlyHint": true},
        "execution": {"taskSupport": "forbidden"},
      },
    ],
  })
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn lists_thinking_levels_only_when_they_are_known() {
    let about = Descriptions {
      run: "delegate".to_owned(),
      list_models: String::new(),
      list_sessions: String::new(),
      read_only: String::new(),
      model: String::new(),
      thinking: "level".to_owned(),
    };
    let tools = tools_list("pi", &["low", "high"], &about);
    assert_eq!(tools["tools"].as_array().map(Vec::len), Some(3));
    assert_eq!(tools["tools"][0]["description"], "delegate");
    let thinking = "/tools/0/inputSchema/properties/thinking";
    assert_eq!(
      tools.pointer(thinking),
      Some(&json!({"description": "level", "type": "string", "enum": ["low", "high"]}))
    );
    let tools = tools_list("acp", &[], &about);
    assert_eq!(
      tools.pointer(thinking),
      Some(&json!({"description": "level", "type": "string"}))
    );
  }
}
