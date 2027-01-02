use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::net::TcpStream;
use std::thread;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(10);
/// Includes the cookies of every other server on localhost.
const MAX_REQUEST: u64 = 64 * 1024;

pub const HTML: &str = "text/html; charset=utf-8";
pub const CSS: &str = "text/css; charset=utf-8";
pub const JS: &str = "text/javascript; charset=utf-8";
pub const JSON: &str = "application/json";
pub const TEXT: &str = "text/plain; charset=utf-8";

/// Preact with its hooks and htm, as one JavaScript module.
pub const HTM_PREACT: &str = include_str!("../vendor/htm-preact.js");

pub struct Response {
  pub status: &'static str,
  pub content_type: &'static str,
  pub body: Vec<u8>,
}

impl Response {
  pub fn ok(
    content_type: &'static str,
    body: impl Into<Vec<u8>>,
  ) -> Response {
    Response {
      status: "200 OK",
      content_type,
      body: body.into(),
    }
  }

  pub fn error(
    status: &'static str,
    message: impl Into<Vec<u8>>,
  ) -> Response {
    Response {
      status,
      content_type: TEXT,
      body: message.into(),
    }
  }
}

/// Answers `GET` requests until the process ends, each on its own thread. `respond` gets the path
/// with its query. Errors are printed after `name`.
pub fn serve(
  listener: &TcpListener,
  name: &str,
  respond: impl Fn(&str) -> Response + Sync,
) {
  let respond = &respond;
  thread::scope(|scope| {
    loop {
      let started = listener.accept().and_then(|(stream, _)| {
        thread::Builder::new().spawn_scoped(scope, move || {
          // Browsers also open connections they don't use, or close them early
          if let Err(error) = handle(&stream, respond)
            && !error.is::<io::Error>()
          {
            eprintln!("{name}: answer a request: {error:#}");
          }
        })
      });
      if let Err(error) = started {
        eprintln!("{name}: accept a connection: {error}");
        thread::sleep(Duration::from_millis(100));
      }
    }
  });
}

fn handle(
  mut stream: &TcpStream,
  respond: impl Fn(&str) -> Response,
) -> anyhow::Result<()> {
  stream.set_read_timeout(Some(TIMEOUT))?;
  stream.set_write_timeout(Some(TIMEOUT))?;
  let mut reader = BufReader::new(stream.take(MAX_REQUEST));
  let mut request = String::new();
  reader.read_line(&mut request)?;
  let mut host = None;
  loop {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
      return Ok(());
    }
    let line = line.trim_end();
    if line.is_empty() {
      break;
    }
    if let Some((name, value)) = line.split_once(':')
      && name.eq_ignore_ascii_case("host")
    {
      host = Some(value.trim().to_owned());
    }
  }
  let response = answer(&request, host.as_deref(), respond);
  write!(
    stream,
    "HTTP/1.1 {}\r\n\
     Content-Type: {}\r\n\
     Content-Length: {}\r\n\
     Connection: close\r\n\
     Cache-Control: no-store\r\n\
     Content-Security-Policy: default-src 'self'; img-src data:; frame-ancestors 'none'\r\n\
     X-Content-Type-Options: nosniff\r\n\r\n",
    response.status,
    response.content_type,
    response.body.len()
  )?;
  stream.write_all(&response.body)?;
  Ok(())
}

fn answer(
  request: &str,
  host: Option<&str>,
  respond: impl Fn(&str) -> Response,
) -> Response {
  // Otherwise a website could point its own name to this machine, and read what is served
  if !host.is_some_and(is_local) {
    return Response::error("403 Forbidden", "Open this page through localhost");
  }
  let mut parts = request.split_whitespace();
  let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
    return Response::error("405 Method Not Allowed", "Only GET is supported");
  };
  respond(target)
}

/// Whether a `Host` header names this machine, with any port: it can be a forwarded one.
fn is_local(host: &str) -> bool {
  let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
  name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1"
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn answers_only_get_requests_to_localhost() {
    let status = |method: &str, host| {
      let request = format!("{method} /a?b HTTP/1.1");
      answer(&request, host, |target| {
        assert_eq!(target, "/a?b");
        Response::ok(TEXT, "")
      })
      .status
    };
    for host in ["localhost", "localhost:4774", "LOCALHOST:80", "127.0.0.1:1"] {
      assert_eq!(status("GET", Some(host)), "200 OK", "{host}");
    }
    for host in [
      None,
      Some(""),
      Some("evil.test:4774"),
      Some("localhost.evil.test"),
    ] {
      assert_eq!(status("GET", host), "403 Forbidden", "{host:?}");
    }
    assert_eq!(status("POST", Some("localhost")), "405 Method Not Allowed");
  }
}
