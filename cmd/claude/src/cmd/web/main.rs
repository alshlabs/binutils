use std::io;
use std::net::Ipv4Addr;
use std::net::TcpListener;
use std::ops::RangeInclusive;

use anyhow::Context;
use platform_http::CSS;
use platform_http::HTM_PREACT;
use platform_http::HTML;
use platform_http::JS;
use platform_http::Response;
use platform_http::serve;

const PORTS: RangeInclusive<u16> = 7000..=7099;

/// Use Claude Code on a web page that only this machine can open. For now the page is a mock: its
/// conversation is made up, and Claude Code isn't started
///
/// Listens on port 7000, or the next free one up to 7099.
#[derive(Debug, clap::Parser)]
#[command(name = "claude web", bin_name = "claude web")]
pub struct ClaudeWebCommand {}

pub fn main(_args: &ClaudeWebCommand) -> anyhow::Result<()> {
  let listener = listen(PORTS)?;
  let port = listener.local_addr().context("read the port")?.port();
  // Not localhost: on macOS that can open AirPlay, which listens on port 7000 of `::1`
  println!("Claude on http://127.0.0.1:{port} (mock)");
  serve(&listener, "claude web", respond);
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

fn respond(target: &str) -> Response {
  match target {
    "/" => Response::ok(HTML, include_str!("page/index.html")),
    "/style.css" => Response::ok(CSS, include_str!("page/style.css")),
    "/app.js" => Response::ok(JS, include_str!("page/app.js")),
    "/transcript.js" => Response::ok(JS, include_str!("page/transcript.js")),
    "/mock.js" => Response::ok(JS, include_str!("page/mock.js")),
    "/vendor/htm-preact.js" => Response::ok(JS, HTM_PREACT),
    _ => Response::error("404 Not Found", "Not found"),
  }
}

#[cfg(test)]
mod tests {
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
}
