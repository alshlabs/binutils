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
const MAX_BODY: u64 = 4 * 1024 * 1024;

pub const HTML: &str = "text/html; charset=utf-8";
pub const CSS: &str = "text/css; charset=utf-8";
pub const JS: &str = "text/javascript; charset=utf-8";
pub const JSON: &str = "application/json";
pub const TEXT: &str = "text/plain; charset=utf-8";
pub const EVENTS: &str = "text/event-stream";

/// Preact with its hooks and htm, as one JavaScript module.
pub const HTM_PREACT: &str = include_str!("../vendor/htm-preact.js");

type Stream = Box<dyn FnOnce(&mut dyn Write) -> io::Result<()> + Send>;

pub struct Response {
  pub status: &'static str,
  pub content_type: &'static str,
  pub body: Vec<u8>,
  stream: Option<Stream>,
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
      stream: None,
    }
  }

  /// A response that `write` sends over time. It ends when `write` returns, and `write` gets an
  /// error once the browser is gone.
  pub fn stream(
    content_type: &'static str,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()> + Send + 'static,
  ) -> Response {
    Response {
      stream: Some(Box::new(write)),
      ..Response::ok(content_type, "")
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
      stream: None,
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
  serve_with_post(listener, name, respond, |_, _| {
    Response::error("405 Method Not Allowed", "Only GET is supported")
  });
}

/// Like `serve`, and answers `POST` requests with `post`, which gets the path and the body. They
/// must be JSON and come from a page of this server, as any website can send requests to it.
pub fn serve_with_post(
  listener: &TcpListener,
  name: &str,
  get: impl Fn(&str) -> Response + Sync,
  post: impl Fn(&str, &[u8]) -> Response + Sync,
) {
  let (get, post) = (&get, &post);
  thread::scope(|scope| {
    loop {
      let started = listener.accept().and_then(|(stream, _)| {
        thread::Builder::new().spawn_scoped(scope, move || {
          // Browsers also open connections they don't use, or close them early
          if let Err(error) = handle(&stream, get, post)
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
  get: impl Fn(&str) -> Response,
  post: impl Fn(&str, &[u8]) -> Response,
) -> anyhow::Result<()> {
  stream.set_read_timeout(Some(TIMEOUT))?;
  stream.set_write_timeout(Some(TIMEOUT))?;
  let mut reader = BufReader::new(stream.take(MAX_REQUEST));
  let mut request = Request::default();
  reader.read_line(&mut request.line)?;
  loop {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
      return Ok(());
    }
    let line = line.trim_end();
    if line.is_empty() {
      break;
    }
    if let Some((name, value)) = line.split_once(':') {
      let header = match name.to_ascii_lowercase().as_str() {
        "host" => &mut request.host,
        "origin" => &mut request.origin,
        "content-type" => &mut request.content_type,
        "content-length" => &mut request.content_length,
        _ => continue,
      };
      *header = Some(value.trim().to_owned());
    }
  }
  let response = answer(&request, get, post, |length| {
    let buffered = u64::try_from(reader.buffer().len())?;
    reader.get_mut().set_limit(length.saturating_sub(buffered));
    let mut body = Vec::new();
    (&mut reader).take(length).read_to_end(&mut body)?;
    anyhow::ensure!(u64::try_from(body.len())? == length, "the body is cut off");
    Ok(body)
  });
  write!(
    stream,
    "HTTP/1.1 {}\r\n\
     Content-Type: {}\r\n\
     Connection: close\r\n\
     Cache-Control: no-store\r\n\
     Content-Security-Policy: default-src 'self'; img-src 'self' data:; frame-ancestors 'none'\r\n\
     X-Content-Type-Options: nosniff\r\n",
    response.status, response.content_type,
  )?;
  if let Some(write) = response.stream {
    stream.write_all(b"\r\n")?;
    write(&mut stream)?;
  } else {
    write!(stream, "Content-Length: {}\r\n\r\n", response.body.len())?;
    stream.write_all(&response.body)?;
  }
  Ok(())
}

#[derive(Default)]
struct Request {
  line: String,
  host: Option<String>,
  origin: Option<String>,
  content_type: Option<String>,
  content_length: Option<String>,
}

fn answer(
  request: &Request,
  get: impl Fn(&str) -> Response,
  post: impl Fn(&str, &[u8]) -> Response,
  read_body: impl FnOnce(u64) -> anyhow::Result<Vec<u8>>,
) -> Response {
  // Otherwise a website could point its own name to this machine, and read what is served
  let Some(host) = request.host.as_deref().filter(|host| is_local(host)) else {
    return Response::error("403 Forbidden", "Open this page through localhost");
  };
  let mut parts = request.line.split_whitespace();
  let target = match (parts.next(), parts.next()) {
    (Some("GET"), Some(target)) => return get(target),
    (Some("POST"), Some(target)) => target,
    _ => {
      return Response::error("405 Method Not Allowed", "Only GET and POST are supported");
    }
  };
  // Otherwise any website could send requests from the user's browser
  let own = format!("http://{host}");
  if !request
    .origin
    .as_ref()
    .is_some_and(|origin| origin.eq_ignore_ascii_case(&own))
  {
    return Response::error("403 Forbidden", "Only the page itself can do this");
  }
  if request.content_type.as_deref() != Some(JSON) {
    return Response::error("415 Unsupported Media Type", "Only JSON is supported");
  }
  let length = request
    .content_length
    .as_ref()
    .and_then(|length| length.parse().ok());
  match length {
    None => Response::error("411 Length Required", "The length is missing"),
    Some(length) if length > MAX_BODY => {
      Response::error("413 Content Too Large", "This is longer than 4 MB")
    }
    Some(length) => match read_body(length) {
      Ok(body) => post(target, &body),
      Err(error) => Response::error("400 Bad Request", format!("read the body: {error:#}")),
    },
  }
}

/// Whether a `Host` header names this machine, with any port: it can be a forwarded one.
fn is_local(host: &str) -> bool {
  let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
  name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1"
}

#[cfg(test)]
mod tests {
  use std::net::Ipv4Addr;

  use super::*;

  #[test]
  fn answers_only_get_requests_to_localhost() {
    let status = |method: &str, host: Option<&str>| {
      let request = Request {
        line: format!("{method} /a?b HTTP/1.1"),
        host: host.map(str::to_owned),
        ..Request::default()
      };
      let get = |target: &str| {
        assert_eq!(target, "/a?b");
        Response::ok(TEXT, "")
      };
      let post = |_: &str, _: &[u8]| Response::ok(TEXT, "");
      answer(&request, get, post, |_| Ok(Vec::new())).status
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
    assert_eq!(status("PUT", Some("localhost")), "405 Method Not Allowed");
  }

  #[test]
  fn answers_post_requests_only_from_its_own_page() {
    let status = |origin: Option<&str>, content_type: &str, length: Option<&str>| {
      let request = Request {
        line: "POST /a HTTP/1.1".to_owned(),
        host: Some("localhost:7000".to_owned()),
        origin: origin.map(str::to_owned),
        content_type: Some(content_type.to_owned()),
        content_length: length.map(str::to_owned),
      };
      let get = |_: &str| Response::ok(TEXT, "");
      let post = |target: &str, body: &[u8]| {
        assert_eq!((target, body), ("/a", &b"{}"[..]));
        Response::ok(TEXT, "")
      };
      answer(&request, get, post, |length| {
        assert_eq!(length, 2);
        Ok(b"{}".to_vec())
      })
      .status
    };
    let own = Some("http://localhost:7000");
    assert_eq!(status(own, JSON, Some("2")), "200 OK");
    for origin in [
      None,
      Some("null"),
      Some("http://evil.test"),
      Some("http://localhost:7001"),
      Some("http://127.0.0.1:7000"),
      Some("https://localhost:7000"),
    ] {
      assert_eq!(
        status(origin, JSON, Some("2")),
        "403 Forbidden",
        "{origin:?}"
      );
    }
    assert_eq!(
      status(own, "text/plain", Some("2")),
      "415 Unsupported Media Type"
    );
    assert_eq!(status(own, JSON, None), "411 Length Required");
    assert_eq!(status(own, JSON, Some("4194305")), "413 Content Too Large");
  }

  #[test]
  fn reads_bodies_and_writes_streams() -> anyhow::Result<()> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    // Longer than the limit for headers, and than what is buffered with them
    let body = "x".repeat(200_000);
    let sent = format!(
      "POST /a HTTP/1.1\r\nHost: {address}\r\nOrigin: http://{address}\r\n\
       content-type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
      body.len()
    );
    let client = thread::spawn(move || -> io::Result<String> {
      let mut stream = TcpStream::connect(address)?;
      stream.write_all(sent.as_bytes())?;
      let mut reply = String::new();
      stream.read_to_string(&mut reply)?;
      Ok(reply)
    });
    let (stream, _) = listener.accept()?;
    handle(
      &stream,
      |_| Response::ok(TEXT, ""),
      |_, body| {
        let length = body.len();
        Response::stream(EVENTS, move |out| {
          write!(out, "one ")?;
          write!(out, "{length}")
        })
      },
    )?;
    drop(stream);
    let reply = client
      .join()
      .map_err(|_| anyhow::anyhow!("the client failed"))??;
    assert!(reply.starts_with("HTTP/1.1 200 OK\r\n"), "{reply}");
    assert!(!reply.contains("Content-Length"), "{reply}");
    assert!(reply.ends_with("\r\n\r\none 200000"), "{reply}");
    Ok(())
  }
}
