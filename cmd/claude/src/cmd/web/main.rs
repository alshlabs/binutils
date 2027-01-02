use std::env;
use std::io;
use std::net::Ipv4Addr;
use std::net::TcpListener;
use std::ops::RangeInclusive;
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
    |target| get(&chats, target),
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
  target: &str,
) -> Response {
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
    "/app.js" => Response::ok(JS, include_str!("page/app.js")),
    "/router.js" => Response::ok(JS, include_str!("page/router.js")),
    "/claude.js" => Response::ok(JS, include_str!("page/claude.js")),
    "/transcript.js" => Response::ok(JS, include_str!("page/transcript.js")),
    "/vendor/htm-preact.js" => Response::ok(JS, HTM_PREACT),
    // The page's own router handles the other paths
    _ => Response::ok(HTML, include_str!("page/index.html")),
  }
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
    "/api/close" => chats.close(field("chat")?)?,
    "/api/prompt" => chats.prompt(field("chat")?, field("text")?)?,
    "/api/model" => chats.set_model(field("chat")?, field("model")?)?,
    "/api/interrupt" => chats.interrupt(field("chat")?)?,
    _ => return Ok(Response::error("404 Not Found", "Not found")),
  }
  Ok(Response::ok(TEXT, ""))
}

#[cfg(test)]
mod tests {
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
      assert_eq!(get(&chats, target).content_type, HTML, "{target}");
    }
    assert_eq!(get(&chats, "/app.js").content_type, JS);
  }
}
