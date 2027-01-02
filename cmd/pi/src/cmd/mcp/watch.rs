use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::net::Ipv4Addr;
use std::net::TcpListener;
use std::path::Path;

use anyhow::Context;
use jiff::Timestamp;
use platform_http::CSS;
use platform_http::HTM_PREACT;
use platform_http::HTML;
use platform_http::JS;
use platform_http::JSON;
use platform_http::Response;
use platform_http::TEXT;
use platform_http::serve;
use platform_subagent_mcp::log_path;
use platform_subagent_mcp::session_running;
use platform_subagent_mcp::valid_session_id;
use serde_json::Value;
use serde_json::json;

use super::list::Session;
use super::list::sessions;
use super::tail::split_entry;

const MAX_LOG_PART: u64 = 1024 * 1024;
const LOG_END: u64 = 64 * 1024;

/// Serves a web page that shows the sessions and their logs, to this machine only.
pub fn watch(
  sessions_dir: &Path,
  port: u16,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
    .with_context(|| format!("listen on port {port}"))?;
  let port = listener.local_addr().context("read the port")?.port();
  writeln!(out, "Watching sessions on http://localhost:{port}")?;
  out.flush()?;
  serve(&listener, "pi mcp", |target| respond(sessions_dir, target));
  Ok(())
}

fn respond(
  sessions_dir: &Path,
  target: &str,
) -> Response {
  let (path, query) = target.split_once('?').unwrap_or((target, ""));
  let response = match path {
    "/" => Ok(Response::ok(HTML, include_str!("watch/index.html"))),
    "/style.css" => Ok(Response::ok(CSS, include_str!("watch/style.css"))),
    "/app.js" => Ok(Response::ok(JS, include_str!("watch/app.js"))),
    "/log.js" => Ok(Response::ok(JS, include_str!("watch/log.js"))),
    "/vendor/htm-preact.js" => Ok(Response::ok(JS, HTM_PREACT)),
    "/api/sessions" => sessions_json(sessions_dir),
    _ => {
      let id = path
        .strip_prefix("/api/sessions/")
        .and_then(|path| path.strip_suffix("/log"))
        .filter(|id| valid_session_id(id));
      let from = query
        .strip_prefix("from=")
        .and_then(|from| from.parse().ok());
      match (id, from) {
        (Some(id), Some(from)) => log_part(&log_path(&sessions_dir.join(id)), from),
        _ => Ok(Response::error("404 Not Found", "Not found")),
      }
    }
  };
  response
    .unwrap_or_else(|error| Response::error("500 Internal Server Error", format!("{error:#}")))
}

fn sessions_json(sessions_dir: &Path) -> anyhow::Result<Response> {
  let mut shown = Vec::new();
  for session in sessions(sessions_dir)? {
    match session_json(&session) {
      Ok(session) => shown.push(session),
      Err(error) => eprintln!("pi mcp: skip a session: {error:#}"),
    }
  }
  Ok(Response::ok(JSON, serde_json::to_vec(&shown)?))
}

fn session_json(session: &Session) -> anyhow::Result<Value> {
  Ok(json!({
    "id": session.id,
    "status": status(&session.dir)?,
    // The browser can be on another machine, with a different clock
    "now": Timestamp::now().to_string(),
    "idle_secs": session.active.elapsed().unwrap_or_default().as_secs(),
    "task": session.meta.label,
    "cwd": session.meta.cwd,
    "model": session.meta.model,
    "read_only": session.meta.read_only,
  }))
}

fn status(dir: &Path) -> anyhow::Result<&'static str> {
  let log = log_path(dir);
  // The lock is only checked without an end in the log, as a run that starts during the check
  // would find the session busy
  if let Some(end) = log_end(&log)? {
    return Ok(end);
  }
  if session_running(dir)? {
    return Ok("running");
  }
  // The run can have ended since the log was read
  if let Some(end) = log_end(&log)? {
    return Ok(end);
  }
  Ok(if log.exists() { "interrupted" } else { "idle" })
}

/// How the last run ended, if the log says so.
fn log_end(path: &Path) -> anyhow::Result<Option<&'static str>> {
  let mut log = match File::open(path) {
    Ok(log) => log,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
    Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
  };
  let mut bytes = Vec::new();
  log
    .metadata()
    .and_then(|metadata| log.seek(SeekFrom::Start(metadata.len().saturating_sub(LOG_END))))
    .and_then(|_| log.read_to_end(&mut bytes))
    .with_context(|| format!("read {}", path.display()))?;
  let text = String::from_utf8_lossy(&bytes);
  Ok(match text.lines().rev().find_map(split_entry) {
    Some((_, "done")) => Some("done"),
    Some((_, "aborted")) => Some("aborted"),
    Some((_, entry)) if entry.starts_with("failed: ") => Some("failed"),
    _ => None,
  })
}

/// The log from a position on, which is empty at its end.
fn log_part(
  path: &Path,
  from: u64,
) -> anyhow::Result<Response> {
  let mut log = match File::open(path) {
    Ok(log) => log,
    Err(error) if error.kind() == io::ErrorKind::NotFound => {
      let message = "This session has no log; logs are deleted after 7 days";
      return Ok(Response::error("404 Not Found", message));
    }
    Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
  };
  if from > log.metadata()?.len() {
    return Ok(Response::error(
      "416 Range Not Satisfiable",
      "The log is shorter",
    ));
  }
  let mut body = Vec::new();
  log
    .seek(SeekFrom::Start(from))
    .and_then(|_| log.take(MAX_LOG_PART).read_to_end(&mut body))
    .with_context(|| format!("read {}", path.display()))?;
  Ok(Response::ok(TEXT, body))
}

#[cfg(test)]
mod tests {
  use std::fs;

  use platform_subagent_mcp::lock_session;
  use platform_subagent_mcp::write_session_meta;

  use super::super::main::SessionMeta;
  use super::*;

  const START: &str = "2027-01-01T03:05:12Z started by me (pid 1)\n";

  fn get(
    dir: &Path,
    target: &str,
  ) -> (&'static str, String) {
    let response = respond(dir, target);
    (
      response.status,
      String::from_utf8_lossy(&response.body).into_owned(),
    )
  }

  #[test]
  fn tells_how_sessions_are_doing() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("1_a");
    fs::create_dir(&dir)?;
    write_session_meta(
      &dir,
      &SessionMeta {
        cwd: "/work".to_owned(),
        model: "p/m".to_owned(),
        read_only: false,
        label: "task".to_owned(),
      },
    )?;
    let shown = || -> anyhow::Result<String> {
      let sessions: Vec<Value> = serde_json::from_str(&get(root.path(), "/api/sessions").1)?;
      let status = sessions
        .first()
        .and_then(|session| session["status"].as_str());
      Ok(status.unwrap_or_default().to_owned())
    };
    assert_eq!(shown()?, "idle");
    for (log, status) in [
      ("2027-01-01T03:05:13Z done\n", "done"),
      ("2027-01-01T03:05:13Z aborted\n", "aborted"),
      ("2027-01-01T03:05:13Z failed: a\n  b\n", "failed"),
      ("2027-01-01T03:05:13Z [text] a\n  done\n\n", "interrupted"),
    ] {
      fs::write(log_path(&dir), format!("{START}{log}"))?;
      assert_eq!(shown()?, status);
    }
    let done = format!("{START}2027-01-01T03:05:13Z done\n");
    fs::write(log_path(&dir), format!("{done}{START}"))?;
    let _lock = lock_session(&dir, "1_a").map_err(anyhow::Error::msg)?;
    assert_eq!(shown()?, "running");
    Ok(())
  }

  #[test]
  fn returns_the_log_from_a_position() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("1_a"))?;
    fs::write(log_path(&root.path().join("1_a")), "abc")?;
    fs::write(root.path().join("log"), "outside")?;
    for (target, status, body) in [
      ("/api/sessions/1_a/log?from=0", "200 OK", "abc"),
      ("/api/sessions/1_a/log?from=2", "200 OK", "c"),
      ("/api/sessions/1_a/log?from=3", "200 OK", ""),
      (
        "/api/sessions/1_a/log?from=4",
        "416 Range Not Satisfiable",
        "The log is shorter",
      ),
      ("/api/sessions/1_a/log", "404 Not Found", "Not found"),
      (
        "/api/sessions/1_a/../log?from=0",
        "404 Not Found",
        "Not found",
      ),
      ("/api/sessions/../log?from=0", "404 Not Found", "Not found"),
    ] {
      assert_eq!(
        get(root.path(), target),
        (status, body.to_owned()),
        "{target}"
      );
    }
    Ok(())
  }
}
