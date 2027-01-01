use serde_json::Value;
use serde_json::json;

/// The parts of the tool descriptions that depend on the agent.
pub struct Descriptions {
  pub run: String,
  pub list_models: String,
  pub list_sessions: String,
  /// None if the agent can't compact a session, which leaves the tool out.
  pub compact: Option<String>,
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
  let session_id = |description: &str| {
    json!({
      "description": description,
      "type": "string",
      "pattern": "^[A-Za-z0-9](?:[A-Za-z0-9._-]*[A-Za-z0-9])?$",
    })
  };
  let mut tools = vec![
    json!({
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
          "session_id": session_id("Session ID to continue; omit to start a new session"),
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
    }),
    json!({
      "name": "list_models",
      "title": format!("List {name} models"),
      "description": about.list_models,
      "inputSchema": {"type": "object", "properties": {}},
      "annotations": {"readOnlyHint": true},
      "execution": {"taskSupport": "forbidden"},
    }),
    json!({
      "name": "list_sessions",
      "title": format!("List {name} sessions"),
      "description": about.list_sessions,
      "inputSchema": {"type": "object", "properties": {}},
      "annotations": {"readOnlyHint": true},
      "execution": {"taskSupport": "forbidden"},
    }),
  ];
  if let Some(compact) = &about.compact {
    tools.push(json!({
      "name": "compact",
      "title": format!("Compact a {name} session"),
      "description": compact,
      "inputSchema": {
        "type": "object",
        "properties": {
          "session_id": session_id("Session ID to compact"),
          "instructions": {
            "description": "What the summary must keep",
            "type": "string",
          },
        },
        "required": ["session_id"],
      },
      "annotations": {
        "readOnlyHint": false,
        "destructiveHint": true,
        "openWorldHint": true,
      },
      "execution": {"taskSupport": "forbidden"},
    }));
  }
  json!({"tools": tools})
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn lists_thinking_levels_and_compact_only_when_the_agent_has_them() {
    let mut about = Descriptions {
      run: "delegate".to_owned(),
      list_models: String::new(),
      list_sessions: String::new(),
      compact: None,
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
    about.compact = Some("shrink".to_owned());
    let tools = tools_list("pi", &[], &about);
    assert_eq!(tools["tools"][3]["name"], "compact");
    assert_eq!(tools["tools"][3]["description"], "shrink");
  }
}
