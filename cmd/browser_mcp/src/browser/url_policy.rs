use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::time::Duration;

use anyhow::Context as _;
use chromiumoxide::Connection;
use chromiumoxide::cdp::CdpEvent;
use chromiumoxide::cdp::CdpEventMessage;
use chromiumoxide::cdp::browser_protocol::fetch::EventRequestPaused;
use chromiumoxide::cdp::browser_protocol::fetch::RequestId;
use chromiumoxide::cdp::browser_protocol::target::AttachToTargetReturns;
use chromiumoxide::cdp::browser_protocol::target::CreateTargetReturns;
use chromiumoxide::cdp::browser_protocol::target::EventAttachedToTarget;
use chromiumoxide::cdp::browser_protocol::target::SessionId;
use chromiumoxide::error::CdpError;
use chromiumoxide::types::CallId;
use chromiumoxide::types::Message;
use chromiumoxide::types::Response;
use futures_util::StreamExt as _;
use serde_json::Value;
use serde_json::json;
use tokio::task::JoinHandle;

const SETUP_TIMEOUT: Duration = Duration::from_secs(10);

// Network rules are set on each target as Chrome reports it. Chromiumoxide
// attaches to each new tab at once, which races with Chrome's hold on the
// tab's first navigation. Top-level document requests are therefore held until
// the rules for their target are confirmed. Nothing waits on a reply before it
// handles the next message, because some targets answer only after other work.
pub async fn start_url_policy(
  ws_url: &str,
  blocked: &[String],
  allowed: &[String],
) -> anyhow::Result<JoinHandle<()>> {
  let conn = Connection::<CdpEventMessage>::connect(ws_url)
    .await
    .context("connect to the browser to apply URL restrictions")?;
  let mut policy = UrlPolicy {
    conn,
    rules: network_rules(blocked, allowed),
    events: VecDeque::new(),
    pending: HashMap::new(),
    sessions: HashMap::new(),
    gate: Gate::default(),
    failed: HashSet::new(),
    setup_waiting: HashSet::new(),
    check_target: None,
  };
  let patterns: Vec<String> = blocked.iter().chain(allowed).cloned().collect();

  tokio::time::timeout(SETUP_TIMEOUT, policy.setup(&patterns))
    .await
    .context("timed out applying URL restrictions")??;

  Ok(tokio::spawn(async move {
    if let Err(error) = policy.run().await {
      eprintln!("browser-mcp: URL restrictions stopped: {error:#}");
    }
  }))
}

// Patterns are passed to Chrome unchanged, so they use URLPattern syntax. A
// blocklist takes each pattern offline. An allowlist takes each pattern online
// and everything else offline, which needs the top-level `offline` left out.
fn network_rules(
  blocked: &[String],
  allowed: &[String],
) -> Value {
  let rule = |url_pattern: &str, offline: bool| {
    json!({
      "urlPattern": url_pattern,
      "offline": offline,
      "latency": 0,
      "downloadThroughput": -1,
      "uploadThroughput": -1,
    })
  };

  if allowed.is_empty() {
    let matched: Vec<Value> = blocked.iter().map(|pattern| rule(pattern, true)).collect();
    json!({ "offline": true, "blockP2P": true, "matchedNetworkConditions": matched })
  } else {
    let mut matched: Vec<Value> = allowed.iter().map(|pattern| rule(pattern, false)).collect();
    matched.push(rule("", true));
    json!({ "blockP2P": true, "matchedNetworkConditions": matched })
  }
}

fn auto_attach() -> Value {
  json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true })
}

// Chrome does not report a pattern it cannot parse, so each one is checked
// before it is used. A pattern that parses but has regexp groups is refused,
// because Chrome does not enforce those in network rules.
fn pattern_problem(
  pattern: &str,
  value: Option<&Value>,
) -> Option<String> {
  match value {
    Some(Value::Bool(false)) => None,
    Some(Value::Bool(true)) => Some(format!(
      "URL pattern {pattern} has a regexp group, which Chrome does not enforce in URL restrictions; remove the parentheses or escape them"
    )),
    Some(Value::String(error)) => Some(format!("URL pattern {pattern} is not valid: {error}")),
    _ => Some(format!(
      "URL pattern {pattern} could not be checked by Chrome"
    )),
  }
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
  Continue,
  Hold,
  Lookup,
}

// The decisions about held requests, kept apart from the connection so they can
// be tested. `T` is whatever identifies a paused request to the caller.
#[derive(Debug)]
struct Gate<T> {
  attached: HashSet<String>,
  confirmed: HashSet<String>,
  held: Vec<(String, T)>,
}

impl<T> Default for Gate<T> {
  fn default() -> Self {
    Self {
      attached: HashSet::new(),
      confirmed: HashSet::new(),
      held: Vec::new(),
    }
  }
}

impl<T> Gate<T> {
  fn attach(
    &mut self,
    target: &str,
  ) {
    self.attached.insert(target.to_owned());
  }

  fn route(
    &self,
    frame: &str,
  ) -> Route {
    if self.confirmed.contains(frame) {
      Route::Continue
    } else if self.attached.contains(frame) {
      Route::Hold
    } else {
      Route::Lookup
    }
  }

  fn hold(
    &mut self,
    frame: String,
    request: T,
  ) {
    self.held.push((frame, request));
  }

  // An error from the lookup means an ordinary subframe, which has no target of
  // its own. A target that exists but is not confirmed yet keeps its request. A
  // target confirmed while the lookup was in flight releases it at once.
  fn lookup_reply(
    &mut self,
    frame: String,
    request: T,
    found: bool,
  ) -> Option<T> {
    if !found || self.confirmed.contains(&frame) {
      Some(request)
    } else {
      self.held.push((frame, request));
      None
    }
  }

  fn confirm(
    &mut self,
    target: &str,
  ) -> Vec<T> {
    self.confirmed.insert(target.to_owned());
    let (released, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.held)
      .into_iter()
      .partition(|(frame, _)| frame == target);
    self.held = waiting;
    released.into_iter().map(|(_, request)| request).collect()
  }

  fn forget(
    &mut self,
    target: &str,
  ) {
    self.attached.remove(target);
    self.confirmed.remove(target);
    self.held.retain(|(frame, _)| frame != target);
  }
}

#[derive(Debug)]
struct Held {
  session: Option<SessionId>,
  request_id: RequestId,
}

// What a sent command is for, so its reply can be acted on when it arrives.
enum Purpose {
  Rule {
    target: String,
    session: SessionId,
    emulate: bool,
  },
  Lookup {
    frame: String,
    request: Held,
  },
  Resume,
  Continue,
  Close,
}

struct UrlPolicy {
  conn: Connection<CdpEventMessage>,
  rules: Value,
  events: VecDeque<CdpEventMessage>,
  pending: HashMap<CallId, Purpose>,
  sessions: HashMap<SessionId, String>,
  gate: Gate<Held>,
  failed: HashSet<String>,
  setup_waiting: HashSet<String>,
  check_target: Option<String>,
}

impl UrlPolicy {
  async fn setup(
    &mut self,
    patterns: &[String],
  ) -> anyhow::Result<()> {
    self.check_patterns(patterns).await?;
    self.events.clear();
    self
      .call(
        "Fetch.enable",
        None,
        json!({ "patterns": [{ "urlPattern": "*", "resourceType": "Document" }] }),
      )
      .await?;
    self
      .call("Target.setAutoAttach", None, auto_attach())
      .await?;

    // Existing targets are reported by the auto-attach reply, which is queued by now.
    while let Some(event) = self.events.pop_front() {
      self.on_event(event)?;
    }
    while !self.setup_waiting.is_empty() {
      if !self.step().await? {
        anyhow::bail!("the browser closed the connection");
      }
    }
    Ok(())
  }

  async fn check_patterns(
    &mut self,
    patterns: &[String],
  ) -> anyhow::Result<()> {
    let created = self
      .call(
        "Target.createTarget",
        None,
        json!({ "url": "about:blank", "hidden": true }),
      )
      .await?;
    let created: CreateTargetReturns =
      serde_json::from_value(created).context("create a tab to check the URL patterns")?;
    let target = created.target_id.inner().to_owned();
    self.check_target = Some(target.clone());

    let checked = self.evaluate_patterns(&target, patterns).await;
    let closed = self
      .call("Target.closeTarget", None, json!({ "targetId": target }))
      .await;
    checked?;
    closed.context("close the tab used to check the URL patterns")?;
    Ok(())
  }

  async fn evaluate_patterns(
    &mut self,
    target: &str,
    patterns: &[String],
  ) -> anyhow::Result<()> {
    let attached = self
      .call(
        "Target.attachToTarget",
        None,
        json!({ "targetId": target, "flatten": true }),
      )
      .await?;
    let attached: AttachToTargetReturns = serde_json::from_value(attached)
      .context("attach to the tab used to check the URL patterns")?;

    for pattern in patterns {
      let expression = format!(
        "(() => {{ try {{ return new URLPattern({}).hasRegExpGroups; }} catch (error) {{ return String(error); }} }})()",
        serde_json::to_string(pattern)?
      );
      let result = self
        .call(
          "Runtime.evaluate",
          Some(attached.session_id.clone()),
          json!({ "expression": expression, "returnByValue": true }),
        )
        .await?;
      if let Some(problem) = pattern_problem(
        pattern,
        result.get("result").and_then(|result| result.get("value")),
      ) {
        anyhow::bail!("{problem}");
      }
    }
    Ok(())
  }

  async fn run(mut self) -> anyhow::Result<()> {
    while self.step().await? {}
    Ok(())
  }

  // Reads one message and acts on it. Returns false when the connection closes.
  async fn step(&mut self) -> anyhow::Result<bool> {
    match self.conn.next().await {
      None => Ok(false),
      Some(Ok(Message::Event(event))) => {
        self.on_event(event)?;
        Ok(true)
      }
      Some(Ok(Message::Response(response))) => {
        self.on_response(response)?;
        Ok(true)
      }
      Some(Err(CdpError::InvalidMessage(..))) => Ok(true),
      Some(Err(error)) => Err(error.into()),
    }
  }

  fn on_event(
    &mut self,
    event: CdpEventMessage,
  ) -> anyhow::Result<()> {
    let CdpEventMessage {
      session_id, params, ..
    } = event;
    match params {
      CdpEvent::TargetAttachedToTarget(attached) => {
        let EventAttachedToTarget {
          session_id,
          target_info,
          ..
        } = *attached;
        let target = target_info.target_id.inner().to_owned();
        if self.check_target.as_deref() == Some(target.as_str()) {
          return Ok(());
        }
        self.sessions.insert(session_id.clone(), target.clone());
        self.failed.remove(&target);
        self.gate.attach(&target);
        if target_info.r#type == "page" {
          self.setup_waiting.insert(target.clone());
        }
        self.start_rules(target, session_id)?;
      }
      CdpEvent::FetchRequestPaused(paused) => {
        self.on_paused(session_id.map(SessionId::from), *paused)?;
      }
      CdpEvent::TargetDetachedFromTarget(detached) => {
        if let Some(target) = self.sessions.remove(&detached.session_id) {
          self.forget(&target);
        }
      }
      CdpEvent::TargetTargetDestroyed(destroyed) => {
        self.forget(destroyed.target_id.inner());
      }
      _ => {}
    }
    Ok(())
  }

  // Chrome handles one session's commands in order, so the three are sent without
  // waiting for each other.
  fn start_rules(
    &mut self,
    target: String,
    session: SessionId,
  ) -> anyhow::Result<()> {
    self.send(
      "Target.setAutoAttach",
      Some(session.clone()),
      auto_attach(),
      Purpose::Rule {
        target: target.clone(),
        session: session.clone(),
        emulate: false,
      },
    )?;
    self.send(
      "Network.enable",
      Some(session.clone()),
      json!({}),
      Purpose::Rule {
        target: target.clone(),
        session: session.clone(),
        emulate: false,
      },
    )?;
    self.send(
      "Network.emulateNetworkConditionsByRule",
      Some(session.clone()),
      self.rules.clone(),
      Purpose::Rule {
        target,
        session,
        emulate: true,
      },
    )
  }

  fn on_response(
    &mut self,
    response: Response,
  ) -> anyhow::Result<()> {
    let Some(purpose) = self.pending.remove(&response.id) else {
      return Ok(());
    };
    let error = response.error.map(|error| error.message);

    match purpose {
      Purpose::Rule {
        target,
        session,
        emulate,
      } => {
        if let Some(message) = error {
          if !self.failed.contains(&target) {
            self.fail(&target, &message);
          }
        } else if emulate && !self.failed.contains(&target) {
          self.setup_waiting.remove(&target);
          self.send(
            "Runtime.runIfWaitingForDebugger",
            Some(session),
            json!({}),
            Purpose::Resume,
          )?;
          for request in self.gate.confirm(&target) {
            self.send_continue(request)?;
          }
        }
      }
      Purpose::Lookup { frame, request } => {
        if let Some(request) = self.gate.lookup_reply(frame, request, error.is_none()) {
          self.send_continue(request)?;
        }
      }
      Purpose::Resume => {
        // A target that has gone away has nothing left to resume.
        if let Some(message) =
          error.filter(|message| !message.contains("Session with given id not found"))
        {
          eprintln!("browser-mcp: could not resume a target: {message}");
        }
      }
      Purpose::Continue => {
        // The request is gone when its page has navigated away, which is normal.
        if let Some(message) = error.filter(|message| !message.contains("InterceptionId")) {
          eprintln!("browser-mcp: could not continue a request: {message}");
        }
      }
      Purpose::Close => {
        if let Some(message) = error {
          eprintln!("browser-mcp: could not close a target: {message}");
        }
      }
    }
    Ok(())
  }

  // A target that cannot get its rules is closed, and is never confirmed or
  // resumed. Its held requests are dropped, so they are never continued.
  fn fail(
    &mut self,
    target: &str,
    reason: &str,
  ) {
    eprintln!("browser-mcp: could not apply URL restrictions to {target}, closing it: {reason}");
    self.failed.insert(target.to_owned());
    self.setup_waiting.remove(target);
    self.gate.forget(target);
    let close = self.send(
      "Target.closeTarget",
      None,
      json!({ "targetId": target }),
      Purpose::Close,
    );
    if let Err(error) = close {
      eprintln!("browser-mcp: could not close {target}: {error:#}");
    }
  }

  fn on_paused(
    &mut self,
    session: Option<SessionId>,
    paused: EventRequestPaused,
  ) -> anyhow::Result<()> {
    let EventRequestPaused {
      request_id,
      frame_id,
      ..
    } = paused;
    let frame = frame_id.inner().to_owned();
    let request = Held {
      session,
      request_id,
    };

    match self.gate.route(&frame) {
      Route::Continue => self.send_continue(request),
      Route::Hold => {
        self.gate.hold(frame, request);
        Ok(())
      }
      Route::Lookup => self.send(
        "Target.getTargetInfo",
        None,
        json!({ "targetId": frame }),
        Purpose::Lookup { frame, request },
      ),
    }
  }

  fn send_continue(
    &mut self,
    request: Held,
  ) -> anyhow::Result<()> {
    self.send(
      "Fetch.continueRequest",
      request.session,
      json!({ "requestId": request.request_id }),
      Purpose::Continue,
    )
  }

  fn forget(
    &mut self,
    target: &str,
  ) {
    self.gate.forget(target);
    self.failed.remove(target);
    self.setup_waiting.remove(target);
  }

  fn send(
    &mut self,
    method: &'static str,
    session: Option<SessionId>,
    params: Value,
    purpose: Purpose,
  ) -> anyhow::Result<()> {
    let id = self.conn.submit_command(method.into(), session, params)?;
    self.pending.insert(id, purpose);
    Ok(())
  }

  async fn call(
    &mut self,
    method: &'static str,
    session: Option<SessionId>,
    params: Value,
  ) -> anyhow::Result<Value> {
    let id = self.conn.submit_command(method.into(), session, params)?;

    loop {
      match self.conn.next().await {
        None => anyhow::bail!("the browser closed the connection"),
        Some(Ok(Message::Response(response))) if response.id == id => {
          return match response.error {
            Some(error) => anyhow::bail!("{method} failed: {}", error.message),
            None => Ok(response.result.unwrap_or_default()),
          };
        }
        Some(Ok(Message::Response(response))) => self.on_response(response)?,
        Some(Ok(Message::Event(event))) => self.events.push_back(event),
        Some(Err(CdpError::InvalidMessage(..))) => {}
        Some(Err(error)) => return Err(error.into()),
      }
    }
  }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use serde_json::Value;
  use serde_json::json;

  use super::Gate;
  use super::Route;
  use super::network_rules;
  use super::pattern_problem;

  fn strings(patterns: &[&str]) -> Vec<String> {
    patterns
      .iter()
      .map(|pattern| (*pattern).to_owned())
      .collect()
  }

  #[test]
  fn request_is_held_until_its_target_is_confirmed() {
    let mut gate = Gate::default();
    gate.attach("tab");

    assert_eq!(gate.route("tab"), Route::Hold);
    gate.hold("tab".to_owned(), 1);
    assert_eq!(gate.confirm("tab"), vec![1]);
    assert_eq!(gate.route("tab"), Route::Continue);
  }

  #[test]
  fn subframe_is_continued_when_the_lookup_finds_no_target() {
    let mut gate: Gate<u32> = Gate::default();

    assert_eq!(gate.route("subframe"), Route::Lookup);
    assert_eq!(gate.lookup_reply("subframe".to_owned(), 2, false), Some(2));
  }

  #[test]
  fn target_confirmed_during_lookup_continues_the_request() {
    let mut gate = Gate::default();
    assert_eq!(gate.route("tab"), Route::Lookup);

    gate.attach("tab");
    assert_eq!(gate.confirm("tab"), Vec::<u32>::new());
    assert_eq!(gate.lookup_reply("tab".to_owned(), 3, true), Some(3));
  }

  #[test]
  fn lookup_that_finds_an_unconfirmed_target_holds_the_request() {
    let mut gate = Gate::default();
    gate.attach("tab");

    assert_eq!(gate.lookup_reply("tab".to_owned(), 4, true), None);
    assert_eq!(gate.confirm("tab"), vec![4]);
  }

  #[test]
  fn held_requests_are_dropped_when_their_target_goes_away() {
    let mut gate = Gate::default();
    gate.attach("tab");
    gate.hold("tab".to_owned(), 5);

    gate.forget("tab");

    assert_eq!(gate.held.len(), 0);
    assert_eq!(gate.route("tab"), Route::Lookup);
    assert_eq!(gate.confirm("tab"), Vec::<u32>::new());
  }

  #[test]
  fn blocklist_takes_each_pattern_offline() {
    assert_eq!(
      network_rules(&strings(&["*://a.test/secret*"]), &[]),
      json!({
        "offline": true,
        "blockP2P": true,
        "matchedNetworkConditions": [{
          "urlPattern": "*://a.test/secret*",
          "offline": true,
          "latency": 0,
          "downloadThroughput": -1,
          "uploadThroughput": -1,
        }],
      })
    );
  }

  #[test]
  fn allowlist_takes_everything_else_offline() {
    assert_eq!(
      network_rules(&[], &strings(&["https://a.test/*"])),
      json!({
        "blockP2P": true,
        "matchedNetworkConditions": [
          {
            "urlPattern": "https://a.test/*",
            "offline": false,
            "latency": 0,
            "downloadThroughput": -1,
            "uploadThroughput": -1,
          },
          {
            "urlPattern": "",
            "offline": true,
            "latency": 0,
            "downloadThroughput": -1,
            "uploadThroughput": -1,
          },
        ],
      })
    );
  }

  #[test]
  fn pattern_checks_name_the_pattern() {
    assert_eq!(
      pattern_problem("*://a.test/*", Some(&Value::Bool(false))),
      None
    );
    assert!(
      pattern_problem("*://a.test/(b)", Some(&Value::Bool(true)))
        .unwrap()
        .contains("*://a.test/(b)")
    );
    assert!(
      pattern_problem(
        "*://[bad",
        Some(&Value::String("TypeError: bad".to_owned()))
      )
      .unwrap()
      .contains("*://[bad")
    );
    assert!(pattern_problem("*://a.test/*", None).is_some());
  }
}
