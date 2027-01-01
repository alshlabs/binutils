//! The client's side of ACP for one run: a message from the agent goes in, the next request
//! comes out.

use std::collections::HashMap;
use std::sync::mpsc::Sender;

use platform_rpc as rpc;
use platform_subagent_mcp::DeltaKind;
use platform_subagent_mcp::Step;
use platform_subagent_mcp::short_text;
use serde_json::Value;
use serde_json::json;

// The ids of our requests, of which one is open at a time
const INITIALIZE: u64 = 1;
const OPEN: u64 = 2;
const SET_MODEL: u64 = 3;
const SET_THINKING: u64 = 4;
const PROMPT: u64 = 5;

pub struct Conversation {
  pub cwd: String,
  /// The agent's ID of the session: the one to resume, then the one that is open.
  pub session: Option<String>,
  pub model: Option<String>,
  pub thinking: Option<String>,
  pub read_only: bool,
  /// None lists the models instead.
  pub prompt: Option<String>,
  pub state: State,
}

/// What is known from the agent's messages.
#[derive(Default)]
pub struct State {
  /// The method that continues a session, if the agent has one.
  resume: Option<&'static str>,
  /// The session's `configOptions`.
  options: Vec<Value>,
  prompted: bool,
  canceled: bool,
  /// The agent's current message.
  text: String,
  message_id: Option<Value>,
  /// The current message ended, as a tool call followed it.
  ended: bool,
  /// Titles of the tool calls, by their ID.
  tools: HashMap<String, String>,
  outcome: Option<Result<String, String>>,
}

impl Conversation {
  pub fn start(commands: Option<&Sender<Value>>) {
    let params = json!({
      "protocolVersion": 1,
      "clientInfo": {"name": env!("CARGO_PKG_NAME"), "version": env!("CARGO_PKG_VERSION")},
      "clientCapabilities": {
        "fs": {"readTextFile": false, "writeTextFile": false},
        "terminal": false,
      },
    });
    send(commands, rpc::request(INITIALIZE, "initialize", &params));
  }

  /// The final answer or an error, once `on_event` is done.
  pub fn outcome(&mut self) -> Result<String, String> {
    let unfinished = || Err("the agent did not finish".to_owned());
    self.state.outcome.take().unwrap_or_else(unfinished)
  }

  /// The agent's ID of the session if the prompt was sent and the session can be resumed.
  pub fn resumable(&self) -> Option<String> {
    let resumable = self.state.prompted && self.state.resume.is_some();
    self.session.clone().filter(|_| resumable)
  }

  /// Asks the agent to cancel the prompt; false when there is none to wait for.
  pub fn cancel(
    &mut self,
    commands: Option<&Sender<Value>>,
  ) -> bool {
    self.state.canceled = true;
    if self.state.prompted {
      let params = json!({"sessionId": self.session});
      send(commands, rpc::notification("session/cancel", &params));
    }
    self.state.prompted
  }

  pub fn on_event(
    &mut self,
    event: &Value,
    commands: Option<&Sender<Value>>,
  ) -> Step {
    let method = event.get("method").and_then(Value::as_str);
    match (method, event.get("id")) {
      (Some("session/request_permission"), Some(id)) => {
        let outcome = if self.state.canceled {
          json!({"outcome": "cancelled"})
        } else {
          permission(event, self.read_only)
        };
        send(commands, rpc::response(id, &json!({"outcome": outcome})));
        Step::Quiet
      }
      (Some(method), Some(id)) => {
        let message = format!("unsupported method {method}");
        send(commands, rpc::error(id, rpc::METHOD_NOT_FOUND, &message));
        Step::Quiet
      }
      (Some("session/update"), None) => self.on_update(event).unwrap_or(Step::Quiet),
      (None, Some(id)) => match self.on_response(id.as_u64(), event) {
        Ok(Some((id, method, params))) => {
          let prompted = id == PROMPT;
          self.state.prompted |= prompted;
          send(commands, rpc::request(id, method, &params));
          if prompted {
            Step::Progress("started".to_owned())
          } else {
            Step::Quiet
          }
        }
        Ok(None) => Step::Done,
        Err(error) => {
          self.state.outcome = Some(Err(error));
          Step::Done
        }
      },
      (Some(_) | None, None) => Step::Quiet,
    }
  }

  /// The next request, or `None` when the outcome is known.
  fn on_response(
    &mut self,
    id: Option<u64>,
    event: &Value,
  ) -> Result<Option<(u64, &'static str, Value)>, String> {
    if let Some(error) = event.get("error") {
      let message = error.get("message").and_then(Value::as_str);
      let details = error
        .get("data")
        .map_or_else(String::new, |data| format!(" {data}"));
      return Err(format!("{}{details}", message.unwrap_or("unknown error")));
    }
    let result = event.get("result").unwrap_or(&Value::Null);
    match id {
      Some(INITIALIZE) => {
        let version = result.get("protocolVersion").and_then(Value::as_u64);
        if version != Some(1) {
          return Err("the agent does not support ACP version 1".to_owned());
        }
        let resume = result.pointer("/agentCapabilities/sessionCapabilities/resume");
        let load = result.pointer("/agentCapabilities/loadSession");
        if resume.is_some_and(|resume| !resume.is_null()) {
          self.state.resume = Some("session/resume");
        } else if load.and_then(Value::as_bool) == Some(true) {
          self.state.resume = Some("session/load");
        }
        self.open_session().map(Some)
      }
      Some(OPEN) => {
        if self.session.is_none() {
          let session = result.get("sessionId").and_then(Value::as_str);
          self.session = Some(session.ok_or("the agent gave no session ID")?.to_owned());
        }
        self.read_options(result);
        match self.set_option(SET_MODEL, "model", self.model.as_deref())? {
          Some(request) => Ok(Some(request)),
          None => self.after_model(),
        }
      }
      Some(SET_MODEL) => {
        // The thinking levels depend on the model
        self.read_options(result);
        self.after_model()
      }
      Some(SET_THINKING) => Ok(self.send_prompt()),
      Some(PROMPT) => {
        let reason = result.get("stopReason").and_then(Value::as_str);
        let text = std::mem::take(&mut self.state.text);
        if reason != Some("end_turn") {
          let reason = reason.unwrap_or("no stop reason");
          let text = if text.is_empty() {
            "no response"
          } else {
            &text
          };
          return Err(format!("({reason}): {text}"));
        }
        self.state.outcome = Some(Ok(text));
        Ok(None)
      }
      _ => Err(format!("the agent answered an unknown request: {event}")),
    }
  }

  fn open_session(&self) -> Result<(u64, &'static str, Value), String> {
    let mut params = json!({"cwd": self.cwd, "mcpServers": []});
    let method = match &self.session {
      None => "session/new",
      Some(session) => {
        params["sessionId"] = json!(session);
        self.state.resume.ok_or("the agent can't resume sessions")?
      }
    };
    Ok((OPEN, method, params))
  }

  fn after_model(&mut self) -> Result<Option<(u64, &'static str, Value)>, String> {
    if self.prompt.is_none() {
      self.state.outcome = Some(self.models());
      return Ok(None);
    }
    match self.set_option(SET_THINKING, "thought_level", self.thinking.as_deref())? {
      Some(request) => Ok(Some(request)),
      None => Ok(self.send_prompt()),
    }
  }

  fn send_prompt(&self) -> Option<(u64, &'static str, Value)> {
    let prompt = json!([{"type": "text", "text": self.prompt.as_ref()?}]);
    let params = json!({"sessionId": self.session, "prompt": prompt});
    Some((PROMPT, "session/prompt", params))
  }

  fn read_options(
    &mut self,
    result: &Value,
  ) {
    if let Some(options) = result.get("configOptions").and_then(Value::as_array) {
      self.state.options.clone_from(options);
    }
  }

  /// The select option of a category; the category itself is optional, so its ID counts too.
  fn option(
    &self,
    category: &str,
  ) -> Option<&Value> {
    let is = |option: &&Value, key: &str| option.get(key).is_some_and(|value| value == category);
    let options = &self.state.options;
    options
      .iter()
      .find(|option| is(option, "category"))
      .or_else(|| options.iter().find(|option| is(option, "id")))
  }

  fn set_option(
    &self,
    id: u64,
    category: &str,
    wanted: Option<&str>,
  ) -> Result<Option<(u64, &'static str, Value)>, String> {
    let Some(wanted) = wanted else {
      return Ok(None);
    };
    let Some(option) = self.option(category) else {
      return Err(format!("the agent has no {category} option"));
    };
    if option
      .get("currentValue")
      .is_some_and(|value| value == wanted)
    {
      return Ok(None);
    }
    let values: Vec<&str> = choices(option).iter().map(|(value, _)| *value).collect();
    if !values.contains(&wanted) {
      return Err(format!(
        "unknown {category} {wanted}, the agent offers: {}",
        short_text(&values.join(", "))
      ));
    }
    let params = json!({"sessionId": self.session, "configId": option.get("id"), "value": wanted});
    Ok(Some((id, "session/set_config_option", params)))
  }

  fn models(&self) -> Result<String, String> {
    let option = self
      .option("model")
      .ok_or("the agent does not offer a choice of models")?;
    let current = |option: &Value| {
      option
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::to_owned)
    };
    let default = current(option).unwrap_or_default();
    let mut lines = vec![format!("Default: {default}")];
    if let Some(option) = self.option("thought_level") {
      let levels: Vec<&str> = choices(option).iter().map(|(value, _)| *value).collect();
      lines.push(format!(
        "Thinking levels of {default}: {} (default {})",
        levels.join(", "),
        current(option).unwrap_or_default()
      ));
    }
    lines.push(String::new());
    let models = choices(option);
    let width = models.iter().map(|(value, _)| value.chars().count()).max();
    let width = width.unwrap_or_default();
    for (value, name) in models {
      lines.push(format!("{value:<width$}  {name}"));
    }
    Ok(lines.join("\n"))
  }

  /// Keeps the agent's last message, and returns what to report.
  fn on_update(
    &mut self,
    event: &Value,
  ) -> Option<Step> {
    let params = event.get("params")?;
    // Loading a session replays it, and an agent's own subagents have sessions too
    if !self.state.prompted || params.get("sessionId")?.as_str() != self.session.as_deref() {
      return None;
    }
    let update = params.get("update")?;
    let state = &mut self.state;
    match update.get("sessionUpdate")?.as_str()? {
      "agent_message_chunk" => {
        let text = update.pointer("/content/text")?.as_str()?;
        let id = update.get("messageId");
        let new_message = state.ended || id != state.message_id.as_ref();
        if new_message {
          state.text.clear();
          state.ended = false;
          state.message_id = id.cloned();
        }
        state.text.push_str(text);
        Some(Step::Delta {
          kind: DeltaKind::Text,
          text: text.to_owned(),
          new_message,
        })
      }
      "agent_thought_chunk" => Some(Step::Delta {
        kind: DeltaKind::Thinking,
        text: update.pointer("/content/text")?.as_str()?.to_owned(),
        new_message: false,
      }),
      "tool_call" | "tool_call_update" => {
        state.ended = true;
        let id = update.get("toolCallId")?.as_str()?;
        let failed = update
          .get("status")
          .is_some_and(|status| status == "failed");
        let title = update.get("title").and_then(Value::as_str).map(short_text);
        let known = state.tools.get(id);
        let changed = title.filter(|title| known != Some(title));
        if failed {
          let title = changed.as_ref().or(known)?;
          return Some(Step::Note(format!("{title} failed")));
        }
        state.tools.insert(id.to_owned(), changed.clone()?);
        changed.map(Step::Note)
      }
      _ => None,
    }
  }
}

fn send(
  commands: Option<&Sender<Value>>,
  message: Value,
) {
  if let Some(commands) = commands
    && let Err(error) = commands.send(message)
  {
    eprintln!("acp-subagent-mcp: send a message to the agent: {error}");
  }
}

/// The values and names of a select option, whose choices can be in groups.
fn choices(option: &Value) -> Vec<(&str, &str)> {
  let mut choices = Vec::new();
  for choice in array(option, "options") {
    if let Some(value) = choice.get("value").and_then(Value::as_str) {
      let name = choice.get("name").and_then(Value::as_str);
      choices.push((value, name.unwrap_or_default()));
    } else {
      choices.extend(self::choices(choice));
    }
  }
  choices
}

fn array<'a>(
  value: &'a Value,
  key: &str,
) -> &'a [Value] {
  let array = value.get(key).and_then(Value::as_array);
  array.map_or_default(Vec::as_slice)
}

/// The answer to a permission request. A tool call that doesn't say what it does isn't a read.
fn permission(
  event: &Value,
  read_only: bool,
) -> Value {
  let params = event.get("params").unwrap_or(&Value::Null);
  let kind = params.pointer("/toolCall/kind").and_then(Value::as_str);
  let wanted = if !read_only || matches!(kind, Some("read" | "search")) {
    ["allow_once", "allow_always"]
  } else {
    ["reject_once", "reject_always"]
  };
  for kind in wanted {
    for option in array(params, "options") {
      if option.get("kind").is_some_and(|value| value == kind) {
        return json!({"outcome": "selected", "optionId": option.get("optionId")});
      }
    }
  }
  json!({"outcome": "cancelled"})
}

#[cfg(test)]
mod tests {
  use std::sync::mpsc;
  use std::sync::mpsc::Receiver;

  use super::*;

  struct Agent {
    conversation: Conversation,
    commands: Sender<Value>,
    outbox: Receiver<Value>,
  }

  impl Agent {
    fn new(
      session: Option<&str>,
      prompt: Option<&str>,
    ) -> Agent {
      let (commands, outbox) = mpsc::channel();
      Agent {
        conversation: Conversation {
          cwd: "/w".to_owned(),
          session: session.map(str::to_owned),
          model: None,
          thinking: None,
          read_only: false,
          prompt: prompt.map(str::to_owned),
          state: State::default(),
        },
        commands,
        outbox,
      }
    }

    /// Sends a message of the agent; returns what the client sends back.
    fn send(
      &mut self,
      message: &Value,
    ) -> Value {
      self.conversation.on_event(message, Some(&self.commands));
      self.outbox.try_recv().unwrap_or_default()
    }

    fn answer(
      &mut self,
      id: u64,
      result: &Value,
    ) -> Value {
      self.send(&rpc::response(&json!(id), result))
    }

    /// Sends an update of session `s`; returns the progress to report.
    fn update(
      &mut self,
      update: &Value,
    ) -> Option<String> {
      let params = json!({"sessionId": "s", "update": update});
      let message = rpc::notification("session/update", &params);
      match self.conversation.on_event(&message, Some(&self.commands)) {
        Step::Note(note) => Some(note),
        Step::Quiet | Step::Log(_) | Step::Progress(_) | Step::Delta { .. } | Step::Done => None,
      }
    }

    fn say(
      &mut self,
      text: &str,
    ) {
      let content = json!({"type": "text", "text": text});
      self.update(&json!({"sessionUpdate": "agent_message_chunk", "content": content}));
    }
  }

  fn models(current: &str) -> Value {
    json!({"id": "model", "name": "Model", "category": "model", "type": "select",
    "currentValue": current, "options": [
      {"group": "g", "name": "G", "options": [{"value": "p/a", "name": "A"}]},
      {"value": "p/long", "name": "Long"},
    ]})
  }

  fn efforts() -> Value {
    json!({"id": "effort", "category": "thought_level", "type": "select", "currentValue": "low",
      "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]})
  }

  #[test]
  fn sets_the_model_then_the_thinking_level_then_prompts() {
    let mut agent = Agent::new(None, Some("hi"));
    agent.conversation.model = Some("p/a".to_owned());
    agent.conversation.thinking = Some("high".to_owned());
    let open = agent.answer(INITIALIZE, &json!({"protocolVersion": 1}));
    assert_eq!(open["method"], "session/new");
    assert_eq!(open["params"], json!({"cwd": "/w", "mcpServers": []}));
    let set = agent.answer(
      OPEN,
      &json!({"sessionId": "s", "configOptions": [models("p/long")]}),
    );
    assert_eq!(set["method"], "session/set_config_option");
    let params = json!({"sessionId": "s", "configId": "model", "value": "p/a"});
    assert_eq!(set["params"], params);
    let options = json!({"configOptions": [models("p/a"), efforts()]});
    let set = agent.answer(SET_MODEL, &options);
    let params = json!({"sessionId": "s", "configId": "effort", "value": "high"});
    assert_eq!(set["params"], params);
    let prompt = agent.answer(SET_THINKING, &json!({"configOptions": []}));
    assert_eq!(prompt["method"], "session/prompt");
    let blocks = json!([{"type": "text", "text": "hi"}]);
    assert_eq!(
      prompt["params"],
      json!({"sessionId": "s", "prompt": blocks})
    );
  }

  #[test]
  fn prompts_at_once_when_the_model_is_already_set() {
    let mut agent = Agent::new(None, Some("hi"));
    agent.conversation.model = Some("p/a".to_owned());
    agent.answer(INITIALIZE, &json!({"protocolVersion": 1}));
    let prompt = agent.answer(
      OPEN,
      &json!({"sessionId": "s", "configOptions": [models("p/a")]}),
    );
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(agent.conversation.resumable(), None);
  }

  #[test]
  fn refuses_what_the_agent_does_not_offer() {
    let open = |model: Option<&str>, thinking: Option<&str>| {
      let mut agent = Agent::new(None, Some("hi"));
      agent.conversation.model = model.map(str::to_owned);
      agent.conversation.thinking = thinking.map(str::to_owned);
      agent.answer(INITIALIZE, &json!({"protocolVersion": 1}));
      agent.answer(
        OPEN,
        &json!({"sessionId": "s", "configOptions": [models("p/a")]}),
      );
      agent.conversation.outcome().err().unwrap_or_default()
    };
    assert_eq!(
      open(Some("nope"), None),
      "unknown model nope, the agent offers: p/a, p/long"
    );
    assert_eq!(
      open(None, Some("high")),
      "the agent has no thought_level option"
    );

    let mut agent = Agent::new(None, Some("hi"));
    agent.answer(INITIALIZE, &json!({"protocolVersion": 2}));
    let error = agent.conversation.outcome().err().unwrap_or_default();
    assert_eq!(error, "the agent does not support ACP version 1");

    let mut agent = Agent::new(None, Some("hi"));
    agent.send(&rpc::error(&json!(OPEN), -32000, "Authentication required"));
    let error = agent.conversation.outcome().err().unwrap_or_default();
    assert_eq!(error, "Authentication required");
  }

  #[test]
  fn resumes_the_way_the_agent_can() {
    let resume = |capabilities: Value| {
      let mut agent = Agent::new(Some("s"), Some("hi"));
      let result = json!({"protocolVersion": 1, "agentCapabilities": capabilities});
      let request = agent.answer(INITIALIZE, &result);
      let error = agent.conversation.outcome().err().unwrap_or_default();
      (
        request["method"].clone(),
        request["params"]["sessionId"].clone(),
        error,
      )
    };
    let both = resume(json!({"loadSession": true, "sessionCapabilities": {"resume": {}}}));
    assert_eq!((both.0, both.1), (json!("session/resume"), json!("s")));
    let load = resume(json!({"loadSession": true}));
    assert_eq!((load.0, load.1), (json!("session/load"), json!("s")));
    let none = resume(json!({"loadSession": false}));
    assert_eq!(
      (none.0, none.2.as_str()),
      (Value::Null, "the agent can't resume sessions")
    );
  }

  #[test]
  fn returns_the_last_message_without_replayed_ones() {
    let mut agent = Agent::new(Some("s"), Some("hi"));
    let capabilities = json!({"loadSession": true});
    agent.answer(
      INITIALIZE,
      &json!({"protocolVersion": 1, "agentCapabilities": capabilities}),
    );
    agent.say("replayed");
    agent.answer(OPEN, &Value::Null);
    agent.say("let me ");
    agent.say("look");
    let call = json!({"sessionUpdate": "tool_call", "toolCallId": "1", "title": "ls"});
    assert_eq!(agent.update(&call), Some("ls".to_owned()));
    let same = json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "title": "ls"});
    assert_eq!(agent.update(&same), None);
    let failed =
      json!({"sessionUpdate": "tool_call_update", "toolCallId": "1", "status": "failed"});
    assert_eq!(agent.update(&failed), Some("ls failed".to_owned()));
    let thought = json!({"sessionUpdate": "agent_thought_chunk", "messageId": "t", "content": {"type": "text", "text": "hm"}});
    assert_eq!(agent.update(&thought), None);
    agent.say("all ");
    agent.say("done");
    agent.answer(PROMPT, &json!({"stopReason": "end_turn"}));
    assert_eq!(agent.conversation.outcome(), Ok("all done".to_owned()));
    assert_eq!(agent.conversation.resumable(), Some("s".to_owned()));
  }

  #[test]
  fn reports_why_a_turn_stopped_early() {
    let mut agent = Agent::new(None, Some("hi"));
    agent.answer(INITIALIZE, &json!({"protocolVersion": 1}));
    agent.answer(OPEN, &json!({"sessionId": "s"}));
    agent.say("so far");
    agent.answer(PROMPT, &json!({"stopReason": "max_tokens"}));
    assert_eq!(
      agent.conversation.outcome(),
      Err("(max_tokens): so far".to_owned())
    );
  }

  #[test]
  fn answers_requests_of_the_agent() {
    let mut agent = Agent::new(None, Some("hi"));
    let mut ask = |read_only: bool, kind: Option<&str>, options: &[&str]| {
      agent.conversation.read_only = read_only;
      let options: Vec<Value> = options
        .iter()
        .map(|kind| json!({"optionId": kind, "kind": kind}))
        .collect();
      let params = json!({"toolCall": {"kind": kind}, "options": options});
      let answer = agent.send(&rpc::request(9, "session/request_permission", &params));
      assert_eq!(answer["id"], 9);
      let outcome = &answer["result"]["outcome"];
      let id = outcome["optionId"].as_str().or(outcome["outcome"].as_str());
      id.unwrap_or_default().to_owned()
    };
    let all = ["allow_always", "allow_once", "reject_once", "reject_always"];
    assert_eq!(ask(false, Some("edit"), &all), "allow_once");
    assert_eq!(ask(false, None, &["allow_always"]), "allow_always");
    assert_eq!(ask(true, Some("read"), &all), "allow_once");
    assert_eq!(ask(true, Some("edit"), &all), "reject_once");
    assert_eq!(ask(true, None, &all), "reject_once");
    assert_eq!(ask(true, Some("edit"), &["allow_once"]), "cancelled");
    let answer = agent.send(&rpc::request(9, "fs/read_text_file", &json!({})));
    assert_eq!(answer["error"]["code"], rpc::METHOD_NOT_FOUND);
  }

  #[test]
  fn cancels_a_prompt_and_its_permission_requests() {
    let mut agent = Agent::new(None, Some("hi"));
    assert!(!agent.conversation.cancel(Some(&agent.commands)));
    agent.answer(INITIALIZE, &json!({"protocolVersion": 1}));
    agent.answer(OPEN, &json!({"sessionId": "s"}));
    assert!(agent.conversation.cancel(Some(&agent.commands)));
    let cancel = agent.outbox.try_recv().unwrap_or_default();
    assert_eq!(cancel["method"], "session/cancel");
    let params = json!({"options": [{"optionId": "a", "kind": "allow_once"}]});
    let answer = agent.send(&rpc::request(9, "session/request_permission", &params));
    assert_eq!(answer["result"]["outcome"], json!({"outcome": "cancelled"}));
  }

  #[test]
  fn lists_the_models_and_thinking_levels() {
    let mut agent = Agent::new(None, None);
    agent.answer(INITIALIZE, &json!({"protocolVersion": 1}));
    let options = json!([models("p/a"), efforts()]);
    agent.answer(OPEN, &json!({"sessionId": "s", "configOptions": options}));
    let lines = [
      "Default: p/a",
      "Thinking levels of p/a: low, high (default low)",
      "",
      "p/a     A",
      "p/long  Long",
    ];
    assert_eq!(agent.conversation.outcome(), Ok(lines.join("\n")));
  }
}
