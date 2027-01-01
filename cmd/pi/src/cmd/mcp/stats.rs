use std::time::Duration;
use std::time::Instant;

use serde_json::Value;

const INTERVAL: Duration = Duration::from_secs(10);

/// What a run has used, from pi's events.
pub struct Stats {
  started: Instant,
  logged: Instant,
  /// When the current response was requested.
  requested: Option<Instant>,
  model_time: Duration,
  output: u64,
  /// The size of the context after the last response, and its limit.
  context: u64,
  context_limit: Option<u64>,
  responses: u64,
  tool_calls: u64,
  failed_tool_calls: u64,
}

impl Stats {
  pub fn new(now: Instant) -> Stats {
    Stats {
      started: now,
      logged: now,
      requested: None,
      model_time: Duration::ZERO,
      output: 0,
      context: 0,
      context_limit: None,
      responses: 0,
      tool_calls: 0,
      failed_tool_calls: 0,
    }
  }

  /// Returns the usage so far after a response, at most once per interval.
  pub fn on_event(
    &mut self,
    event: &Value,
    now: Instant,
  ) -> Option<String> {
    match event.get("type")?.as_str()? {
      "response" if event.get("command")? == "get_state" => {
        self.context_limit = event.pointer("/data/model/contextWindow")?.as_u64();
      }
      "turn_start" => self.requested = Some(now),
      "tool_execution_start" => self.tool_calls = self.tool_calls.saturating_add(1),
      "tool_execution_end" if event.get("isError")? == true => {
        self.failed_tool_calls = self.failed_tool_calls.saturating_add(1);
      }
      "message_end" if event.pointer("/message/role")? == "assistant" => {
        let requested = self.requested.take();
        let usage = event.pointer("/message/usage")?;
        let context = usage.get("totalTokens")?.as_u64()?;
        // A response that failed before it used anything
        if context == 0 {
          return None;
        }
        self.context = context;
        self.output = self.output.saturating_add(usage.get("output")?.as_u64()?);
        self.responses = self.responses.saturating_add(1);
        if let Some(requested) = requested {
          let time = now.saturating_duration_since(requested);
          self.model_time = self.model_time.saturating_add(time);
        }
        if now.saturating_duration_since(self.logged) >= INTERVAL {
          self.logged = now;
          return Some(format!(
            "tokens: {} output in {}, {} tok/s, context {}",
            self.output,
            time(self.model_time),
            self.rate(self.model_time),
            self.context()
          ));
        }
      }
      _ => {}
    }
    None
  }

  /// The usage of the whole run; none if pi never responded.
  pub fn summary(
    &self,
    now: Instant,
  ) -> Option<String> {
    if self.responses == 0 {
      return None;
    }
    let total = now.saturating_duration_since(self.started);
    Some(format!(
      "summary:\n\
       time      {} total, {} model, {} other\n\
       tokens    {} output, {} tok/s, {} tok/s overall\n\
       context   {}\n\
       activity  {} responses, {} tool calls, {} failed",
      time(total),
      time(self.model_time),
      time(total.saturating_sub(self.model_time)),
      self.output,
      self.rate(self.model_time),
      self.rate(total),
      self.context(),
      self.responses,
      self.tool_calls,
      self.failed_tool_calls
    ))
  }

  fn rate(
    &self,
    time: Duration,
  ) -> u128 {
    u128::from(self.output) * 1_000 / time.as_millis().max(1)
  }

  /// The last known size of the context; none if pi never responded.
  pub fn last_context(&self) -> Option<String> {
    (self.context > 0).then(|| self.context())
  }

  fn context(&self) -> String {
    let used = self.context;
    let percent = |limit| used.saturating_mul(100).checked_div(limit);
    match self
      .context_limit
      .and_then(|limit| Some((limit, percent(limit)?)))
    {
      Some((limit, percent)) => format!("{used}/{limit} ({percent}%)"),
      None => used.to_string(),
    }
  }
}

fn time(time: Duration) -> String {
  let seconds = time.as_secs();
  match seconds {
    0..60 => format!("{seconds}s"),
    60..3_600 => format!("{}m{}s", seconds / 60, seconds % 60),
    _ => format!("{}h{}m", seconds / 3_600, seconds % 3_600 / 60),
  }
}

#[cfg(test)]
mod tests {
  use serde_json::json;

  use super::*;

  #[test]
  fn adds_up_a_run() {
    let start = Instant::now();
    let mut stats = Stats::new(start);
    let mut send = |at: u64, event: Value| stats.on_event(&event, start + Duration::from_secs(at));
    let response = |output: u64, total: u64| {
      let usage = json!({"output": output, "totalTokens": total});
      json!({"type": "message_end", "message": {"role": "assistant", "usage": usage}})
    };
    let request = || json!({"type": "turn_start"});
    let tool = |failed: bool| json!({"type": "tool_execution_end", "isError": failed});

    send(0, request());
    assert_eq!(send(5, response(1_000, 50)), None);
    send(5, json!({"type": "tool_execution_start"}));
    send(10, tool(false));
    send(10, request());
    assert_eq!(
      send(25, response(1_000, 100)).as_deref(),
      Some("tokens: 2000 output in 20s, 100 tok/s, context 100")
    );
    let limit = json!({"model": {"contextWindow": 400}});
    send(
      26,
      json!({"type": "response", "command": "get_state", "data": limit}),
    );
    send(26, json!({"type": "tool_execution_start"}));
    send(30, tool(true));
    send(30, request());
    assert_eq!(send(34, response(0, 0)), None);
    assert_eq!(
      send(
        34,
        json!({"type": "message_end", "message": {"role": "assistant"}})
      ),
      None
    );
    send(34, request());
    assert_eq!(send(34, response(0, 120)), None);
    send(34, request());
    assert_eq!(
      send(74, response(1_000, 200)).as_deref(),
      Some("tokens: 3000 output in 1m0s, 50 tok/s, context 200/400 (50%)")
    );
    assert_eq!(
      stats.summary(start + Duration::from_secs(3_700)).as_deref(),
      Some(
        "summary:\n\
         time      1h1m total, 1m0s model, 1h0m other\n\
         tokens    3000 output, 50 tok/s, 0 tok/s overall\n\
         context   200/400 (50%)\n\
         activity  4 responses, 2 tool calls, 1 failed"
      )
    );
  }

  #[test]
  fn has_no_summary_without_a_response() {
    let now = Instant::now();
    let mut stats = Stats::new(now);
    stats.on_event(&json!({"type": "turn_start"}), now);
    assert_eq!(stats.summary(now), None);
  }
}
