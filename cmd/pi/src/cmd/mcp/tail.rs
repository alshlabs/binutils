use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::Context;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use platform_subagent_mcp::log_path;
use platform_subagent_mcp::session_running;
use platform_subagent_mcp::valid_session_id;

const POLL: Duration = Duration::from_millis(200);
const TIME_LEN: usize = "2027-01-01T03:05:12Z".len();

const RED: &str = "\u{1b}[31m";
const GREEN: &str = "\u{1b}[32m";
const CYAN: &str = "\u{1b}[36m";
const DIM: &str = "\u{1b}[2m";
const DIM_ITALIC: &str = "\u{1b}[2;3m";
const RESET: &str = "\u{1b}[0m";

/// Copies the log of a session to `out`, until the session has no run.
pub fn tail(
  sessions_dir: &Path,
  id: &str,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let dir = sessions_dir.join(id);
  if !valid_session_id(id) || !dir.is_dir() {
    anyhow::bail!("session {id} not found");
  }
  let path = log_path(&dir);
  let mut log = None;
  loop {
    // Before reading: what a run logs last is there once it has ended
    let running = session_running(&dir)?;
    if log.is_none() {
      log = match File::open(&path) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
      };
    }
    if let Some(log) = &mut log {
      copy(log, out).with_context(|| format!("follow {}", path.display()))?;
    }
    if !running {
      return log
        .map(|_| ())
        .with_context(|| format!("session {id} has no log; logs are deleted after 7 days"));
    }
    thread::sleep(POLL);
  }
}

fn copy(
  log: &mut File,
  out: &mut impl Write,
) -> io::Result<()> {
  let mut buf = [0; 8192];
  loop {
    let read = log.read(&mut buf)?;
    let Some(bytes) = buf.get(..read).filter(|bytes| !bytes.is_empty()) else {
      return out.flush();
    };
    out.write_all(bytes)?;
  }
}

/// `text` without what could control the terminal.
pub fn printable(text: &str) -> String {
  text
    .chars()
    .filter(|ch| *ch == '\t' || !ch.is_control())
    .collect()
}

/// The time and the text of a log line that starts an entry.
pub fn split_entry(line: &str) -> Option<(Timestamp, &str)> {
  let (time, entry) = line.split_at_checked(TIME_LEN)?;
  Some((time.parse().ok()?, entry.strip_prefix(' ')?))
}

/// Styles the log that is written to it, and passes it on.
pub struct Styled<W> {
  out: W,
  colors: bool,
  timezone: TimeZone,
  /// The day of the last entry.
  date: Date,
  /// What was written but can't be shown yet.
  pending: Vec<u8>,
  /// Whether the start of the current line has been shown.
  in_line: bool,
  /// The color of the current entry.
  color: &'static str,
  /// Whether the current entry is the output of a tool, which isn't shown.
  hidden: bool,
}

impl<W: Write> Styled<W> {
  /// The day is shown where it changes, starting from `date`.
  pub fn new(
    out: W,
    colors: bool,
    timezone: TimeZone,
    date: Date,
  ) -> Styled<W> {
    Styled {
      out,
      colors,
      timezone,
      date,
      pending: Vec::new(),
      in_line: false,
      color: "",
      hidden: false,
    }
  }

  /// Ends a line that was cut off.
  pub fn finish(mut self) -> io::Result<()> {
    if self.in_line || !self.pending.is_empty() {
      self.write_all(b"\n")?;
    }
    self.out.flush()
  }

  fn paint(
    &mut self,
    color: &str,
    text: &str,
  ) -> io::Result<()> {
    if self.hidden {
      return Ok(());
    }
    let text = printable(text);
    if text.is_empty() || color.is_empty() || !self.colors {
      self.out.write_all(text.as_bytes())
    } else {
      write!(self.out, "{color}{text}{RESET}")
    }
  }

  /// Shows the start of a line, and leaves the rest of it pending. False if more is needed.
  fn start_line(&mut self) -> io::Result<bool> {
    if self.pending.starts_with(b"\n") {
      self.in_line = true;
      return Ok(true);
    }
    if self.pending.starts_with(b"  ") {
      self.pending.drain(..2);
      self.in_line = true;
      if !self.hidden {
        self.out.write_all(b"          ")?;
      }
      return Ok(true);
    }
    let end = self.pending.iter().position(|byte| *byte == b'\n');
    let line = self.pending.get(..end.unwrap_or(self.pending.len()));
    let line = String::from_utf8_lossy(line.unwrap_or_default()).into_owned();
    let Some((time, entry)) = split_entry(&line) else {
      self.in_line = end.is_some();
      if self.in_line {
        self.color = "";
        self.hidden = false;
      }
      return Ok(self.in_line);
    };
    let streamed = [("[text] ", ""), ("[thinking] ", DIM_ITALIC)];
    for (tag, color) in streamed {
      if entry.starts_with(tag) {
        self.pending.drain(..TIME_LEN + 1 + tag.len());
        return self.start_entry(time, color, "");
      }
    }
    // Other entries are written whole, so their style can depend on all of it
    if end.is_none() {
      return Ok(false);
    }
    if entry.starts_with("[output] ") {
      self.hidden = true;
      self.in_line = true;
      return Ok(true);
    }
    self.pending.drain(..=TIME_LEN);
    if entry.starts_with("started by ") {
      self.start_entry(time, GREEN, "● ")
    } else if entry.starts_with("model=") || entry.starts_with("tokens: ") || entry == "summary:" {
      self.start_entry(time, DIM, "")
    } else if entry == "done" {
      self.start_entry(time, GREEN, "✓ ")
    } else if entry == "aborted" || entry.starts_with("failed: ") {
      self.start_entry(time, RED, "✗ ")
    } else if let Some((tool, _)) = entry.split_once(": ") {
      self.pending.drain(..tool.len() + 2);
      self.start_entry(time, "", "")?;
      self.paint(CYAN, tool)?;
      self.out.write_all(b"  ")?;
      Ok(true)
    } else if entry.ends_with(" failed") {
      self.start_entry(time, RED, "✗ ")
    } else {
      self.start_entry(time, "", "")
    }
  }

  fn start_entry(
    &mut self,
    time: Timestamp,
    color: &'static str,
    mark: &str,
  ) -> io::Result<bool> {
    self.hidden = false;
    let time = self.timezone.to_datetime(time);
    if time.date() != self.date {
      self.date = time.date();
      self.paint(DIM, &format!("── {} ──", self.date))?;
      self.out.write_all(b"\n")?;
    }
    self.paint(DIM, &time.strftime("%H:%M:%S").to_string())?;
    self.out.write_all(b"  ")?;
    self.paint(color, mark)?;
    self.color = color;
    self.in_line = true;
    Ok(true)
  }
}

impl<W: Write> Write for Styled<W> {
  fn write(
    &mut self,
    bytes: &[u8],
  ) -> io::Result<usize> {
    self.pending.extend_from_slice(bytes);
    while !self.pending.is_empty() {
      if !self.in_line && !self.start_line()? {
        break;
      }
      let end = self.pending.iter().position(|byte| *byte == b'\n');
      let ready = end.unwrap_or_else(|| whole_chars(&self.pending));
      let text: Vec<u8> = self.pending.drain(..ready).collect();
      self.paint(self.color, &String::from_utf8_lossy(&text))?;
      if end.is_none() {
        break;
      }
      self.pending.drain(..1);
      if !self.hidden {
        self.out.write_all(b"\n")?;
      }
      self.in_line = false;
    }
    Ok(bytes.len())
  }

  fn flush(&mut self) -> io::Result<()> {
    self.out.flush()
  }
}

/// The length of `bytes` without a character that is cut off at its end.
fn whole_chars(bytes: &[u8]) -> usize {
  match std::str::from_utf8(bytes) {
    Err(error) if error.error_len().is_none() => error.valid_up_to(),
    _ => bytes.len(),
  }
}

#[cfg(test)]
mod tests {
  use std::fs;
  use std::fs::OpenOptions;

  use jiff::civil::date;
  use jiff::tz::offset;
  use platform_subagent_mcp::lock_session;

  use super::*;

  const LOG: &str = "\
2027-01-01T03:05:12Z started by a (pid 1)
2027-01-01T03:05:12Z model=p/m cwd=/a: b failed
2027-01-01T03:05:13Z [thinking] hm
2027-01-01T03:05:14Z [text] é\u{1b}[2Jone

  2027-01-01T03:05:14Z done
2027-01-01T03:05:15Z bash: a: b failed
2027-01-01T03:05:15Z [output] bash: a: b failed
  hidden

  hidden
2027-01-01T03:05:15Z tokens: 1
2027-01-01T03:05:15Z summary:
  time
2027-01-01T13:05:16Z bash failed
2027-01-01T13:05:17Z failed: x
  y
2027-01-01T13:05:18Z done
";

  /// The styled log, when it arrives in parts of `size` bytes.
  fn style(
    log: &str,
    size: usize,
    colors: bool,
  ) -> anyhow::Result<String> {
    let mut out = Vec::new();
    let timezone = TimeZone::fixed(offset(11));
    let mut styled = Styled::new(&mut out, colors, timezone, date(2027, 1, 1));
    for part in log.as_bytes().chunks(size) {
      styled.write_all(part)?;
    }
    styled.finish()?;
    Ok(String::from_utf8(out)?)
  }

  #[test]
  fn shows_local_times_and_no_control_characters() -> anyhow::Result<()> {
    let expected = "\
14:05:12  ● started by a (pid 1)
14:05:12  model=p/m cwd=/a: b failed
14:05:13  hm
14:05:14  é[2Jone

          2027-01-01T03:05:14Z done
14:05:15  bash  a: b failed
14:05:15  tokens: 1
14:05:15  summary:
          time
── 2027-01-02 ──
00:05:16  ✗ bash failed
00:05:17  ✗ failed: x
          y
00:05:18  ✓ done
";
    for size in [1, 3, 30, LOG.len()] {
      assert_eq!(style(LOG, size, false)?, expected, "{size}");
    }
    Ok(())
  }

  #[test]
  fn colors_entries() -> anyhow::Result<()> {
    let styled = style(LOG, LOG.len(), true)?;
    for expected in [
      "\u{1b}[2m14:05:12\u{1b}[0m  \u{1b}[32m● \u{1b}[0m\u{1b}[32mstarted by a (pid 1)\u{1b}[0m\n",
      "  \u{1b}[2mmodel=p/m cwd=/a: b failed\u{1b}[0m\n",
      "  \u{1b}[2;3mhm\u{1b}[0m\n",
      "  é[2Jone\n",
      "  \u{1b}[36mbash\u{1b}[0m  a: b failed\n",
      "  \u{1b}[2mtokens: 1\u{1b}[0m\n",
      "          \u{1b}[2mtime\u{1b}[0m\n",
      "\u{1b}[31mbash failed\u{1b}[0m\n",
      "          \u{1b}[31my\u{1b}[0m\n",
    ] {
      assert!(styled.contains(expected), "{expected:?} in {styled:?}");
    }
    Ok(())
  }

  #[test]
  fn shows_streamed_text_at_once_and_ends_a_cut_off_line() -> anyhow::Result<()> {
    let mut out = Vec::new();
    let mut styled = Styled::new(&mut out, false, TimeZone::UTC, date(2027, 1, 1));
    styled.write_all(b"2027-01-01T03:05:14Z [text] one")?;
    assert_eq!(String::from_utf8_lossy(styled.out), "03:05:14  one");
    styled.finish()?;
    assert_eq!(String::from_utf8(out)?, "03:05:14  one\n");
    assert_eq!(style("cut", 1, false)?, "cut\n");
    Ok(())
  }

  #[test]
  fn follows_a_session_until_its_run_ends() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("s");
    fs::create_dir(&dir)?;
    let error = |id: &str| {
      let error = tail(root.path(), id, &mut io::sink()).err();
      error.map_or_default(|error| error.to_string())
    };
    assert_eq!(error("gone"), "session gone not found");
    assert_eq!(error("../s"), "session ../s not found");
    assert!(error("s").starts_with("session s has no log"));

    let lock = lock_session(&dir, "s").map_err(anyhow::Error::msg)?;
    let writer = thread::spawn(move || -> io::Result<()> {
      for line in ["one\n", "two\n", "\u{1b}three\n"] {
        thread::sleep(POLL);
        let mut options = OpenOptions::new();
        let mut log = options.create(true).append(true).open(log_path(&dir))?;
        log.write_all(line.as_bytes())?;
      }
      drop(lock);
      Ok(())
    });
    let mut out = Vec::new();
    tail(root.path(), "s", &mut out)?;
    assert_eq!(String::from_utf8(out)?, "one\ntwo\n\u{1b}three\n");
    match writer.join() {
      Ok(result) => Ok(result?),
      Err(_) => anyhow::bail!("writer thread failed"),
    }
  }
}
