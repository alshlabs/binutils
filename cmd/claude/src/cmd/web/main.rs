use std::env;
use std::io;
use std::net::Ipv4Addr;
use std::net::TcpListener;
use std::ops::RangeInclusive;
use std::path::Path;
use std::process;
use std::sync::Arc;

use anyhow::Context;
use platform_http::CSS;
use platform_http::EVENTS;
use platform_http::HTM_PREACT;
use platform_http::HTML;
use platform_http::JS;
use platform_http::JSON;
use platform_http::Response;
use platform_http::TEXT;
use platform_http::serve_with_post;
use platform_subagent_mcp::LOG_JS;
use platform_subagent_mcp::find_log;
use platform_subagent_mcp::log_path;
use platform_subagent_mcp::log_response;
use platform_subagent_mcp::run_dir;
use platform_subagent_mcp::valid_session_id;
use serde_json::Value;
use serde_json::json;

use super::chats::Chats;
use super::history::history_dir;

const PORTS: RangeInclusive<u16> = 7000..=7099;

/// Use Claude Code on a web page that only this machine can open
///
/// Claude works in the current folder without asking for permission. Listens on port 7000, or the
/// next free one up to 7099. Ctrl+C stops it and all its chats.
#[derive(Debug, clap::Parser)]
#[command(name = "claude web", bin_name = "claude web")]
pub struct ClaudeWebCommand {}

pub fn main(_args: &ClaudeWebCommand) -> anyhow::Result<()> {
  let cwd = env::current_dir()
    .and_then(dunce::canonicalize)
    .context("find the current folder")?;
  let history = history_dir(&cwd);
  let chats = Chats::new(crate::claude_path()?, cwd, history);
  let pi_sessions = run_dir("pi")?.join("sessions");
  let listener = listen(PORTS)?;
  let port = listener.local_addr().context("read the port")?.port();
  // Not localhost: on macOS that can open AirPlay, which listens on port 7000 of `::1`
  println!("Claude on http://127.0.0.1:{port}");

  // Claude Code goes on working when only the server ends
  let stopped = Arc::clone(&chats);
  ctrlc::set_handler(move || {
    if let Err(error) = stopped.stop() {
      eprintln!("claude web: stop the chats: {error:#}");
    }
    process::exit(0);
  })
  .context("listen for Ctrl+C")?;
  chats.create(None)?;

  serve_with_post(
    &listener,
    "claude web",
    |target| get(&chats, &pi_sessions, target),
    |target, body| post(&chats, target, body).unwrap_or_else(|error| failed(&error)),
  );
  Ok(())
}

/// Listens on the first port that isn't in use.
fn listen(ports: RangeInclusive<u16>) -> anyhow::Result<TcpListener> {
  for port in ports.clone() {
    match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
      Err(error) if error.kind() == io::ErrorKind::AddrInUse => {}
      result => return result.with_context(|| format!("listen on port {port}")),
    }
  }
  anyhow::bail!("ports {} to {} are in use", ports.start(), ports.end())
}

fn failed(error: &anyhow::Error) -> Response {
  Response::error("500 Internal Server Error", format!("{error:#}"))
}

fn get(
  chats: &Arc<Chats>,
  pi_sessions: &Path,
  target: &str,
) -> Response {
  if let Some(query) = target.strip_prefix("/api/pi?") {
    return pi_log(pi_sessions, query).unwrap_or_else(|error| failed(&error));
  }
  match target {
    "/api/events" => {
      let chats = Arc::clone(chats);
      Response::stream(EVENTS, move |out| chats.write_events(out))
    }
    "/api/past" => match chats.past() {
      Ok(past) => Response::ok(JSON, Value::from(past).to_string()),
      Err(error) => failed(&error),
    },
    "/style.css" => Response::ok(CSS, include_str!("page/style.css")),
    "/favicon.svg" => Response::ok("image/svg+xml", include_str!("../../../favicon.svg")),
    "/manifest.json" => Response::ok(JSON, include_str!("page/manifest.json")),
    "/app.js" => Response::ok(JS, include_str!("page/app.js")),
    "/router.js" => Response::ok(JS, include_str!("page/router.js")),
    "/files.js" => Response::ok(JS, include_str!("page/files.js")),
    "/claude.js" => Response::ok(JS, include_str!("page/claude.js")),
    "/transcript.js" => Response::ok(JS, include_str!("page/transcript.js")),
    "/log.js" => Response::ok(JS, LOG_JS),
    "/vendor/htm-preact.js" => Response::ok(JS, HTM_PREACT),
    // The page's own router handles the other paths
    _ => Response::ok(HTML, include_str!("page/index.html")),
  }
}

/// The log of a session of `pi --mode mcp` from a position on. The session is given by its id, or
/// by the call that created it, as Claude Code only learns the id when the call ends.
fn pi_log(
  sessions: &Path,
  query: &str,
) -> anyhow::Result<Response> {
  let (session, from) = query
    .split_once("&from=")
    .context("the request has no from")?;
  let from = from.parse().context("read the position")?;
  let log = match session.split_once('=') {
    Some(("session", id)) if valid_session_id(id) => Some(log_path(&sessions.join(id))),
    Some(("call", id)) => find_log(sessions, id)?,
    _ => anyhow::bail!("the request has no valid session"),
  };
  // Pi has yet to start
  log.map_or_else(
    || Ok(Response::ok(TEXT, "")),
    |log| log_response(&log, from),
  )
}

fn post(
  chats: &Arc<Chats>,
  target: &str,
  body: &[u8],
) -> anyhow::Result<Response> {
  let body: Value = serde_json::from_slice(body).context("read the request")?;
  let field = |name: &str| {
    body[name]
      .as_str()
      .with_context(|| format!("the request has no {name}"))
  };
  match target {
    "/api/create" => {
      let chat = chats.create(body["replaces"].as_str())?;
      return Ok(Response::ok(JSON, json!({"chat": chat}).to_string()));
    }
    "/api/resume" => {
      let found = chats.resume(field("chat")?, body["replaces"].as_str())?;
      return Ok(Response::ok(JSON, json!({"found": found}).to_string()));
    }
    "/api/fork" => {
      let chat = chats.fork(field("chat")?, body["before"].as_str())?;
      return Ok(Response::ok(JSON, json!({"chat": chat}).to_string()));
    }
    "/api/reorder" => chats.reorder(field("chat")?, body["before"].as_str())?,
    "/api/close" => chats.close(field("chat")?)?,
    "/api/close-subagent" => {
      chats.close_subagent(field("chat")?, field("task")?, body["stop"] == true)?;
    }
    "/api/open-subagent" => chats.open_subagent(field("chat")?, field("task")?)?,
    "/api/prompt" => {
      let files = body["files"].as_array().map_or(&[][..], Vec::as_slice);
      chats.prompt(field("chat")?, field("text")?, files)?;
    }
    "/api/model" => chats.set_model(field("chat")?, field("model")?)?,
    "/api/interrupt" => chats.interrupt(field("chat")?)?,
    _ => return Ok(Response::error("404 Not Found", "Not found")),
  }
  Ok(Response::ok(TEXT, ""))
}

#[cfg(test)]
mod tests {
  use std::fs;
  use std::path::PathBuf;

  use super::*;

  #[test]
  fn listens_on_the_next_port_when_one_is_in_use() -> anyhow::Result<()> {
    let used = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let port = used.local_addr()?.port();
    assert!(listen(port..=port).is_err());
    let next = listen(port..=u16::MAX)?.local_addr()?.port();
    assert!(next > port, "{next} after {port}");
    Ok(())
  }

  #[test]
  fn serves_the_page_for_the_paths_of_its_router() {
    let chats = Chats::new(PathBuf::new(), PathBuf::new(), Ok(PathBuf::new()));
    for target in [
      "/",
      "/job",
      "/job/agent",
      "/job(settings/model)",
      "/job?a=b",
    ] {
      assert_eq!(
        get(&chats, Path::new(""), target).content_type,
        HTML,
        "{target}"
      );
    }
    assert_eq!(get(&chats, Path::new(""), "/app.js").content_type, JS);
  }

  #[test]
  fn returns_the_log_of_a_pi_session() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    fs::create_dir_all(sessions.join("1_a"))?;
    let log = "T started by me (pid 1) for toolu_1\n";
    fs::write(log_path(&sessions.join("1_a")), log)?;
    fs::write(root.path().join("log"), "outside")?;
    for (query, body) in [
      ("session=1_a&from=0", log),
      ("call=toolu_1&from=0", log),
      ("call=toolu_1&from=2", &log[2..]),
      ("call=toolu_2&from=0", ""),
    ] {
      let response = pi_log(&sessions, query)?;
      assert_eq!(response.status, "200 OK", "{query}");
      assert_eq!(response.body, body.as_bytes(), "{query}");
    }
    assert!(pi_log(&sessions, "session=..&from=0").is_err());
    Ok(())
  }
}
