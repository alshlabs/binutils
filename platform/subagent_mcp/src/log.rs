use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use platform_http::Response;
use platform_http::TEXT;

use crate::session::lock_session;

/// A script for web pages that parses logs.
pub const LOG_JS: &str = include_str!("log.js");

const MAX_LOG_PART: u64 = 1024 * 1024;
const MAX_LOG_AGE: Duration = Duration::from_hours(7 * 24);

/// What an agent streams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaKind {
  Text,
  Thinking,
}

impl DeltaKind {
  fn label(self) -> &'static str {
    match self {
      DeltaKind::Text => "text",
      DeltaKind::Thinking => "thinking",
    }
  }
}

/// The folder for logs and sessions: `~/.cache/<name>`.
pub fn run_dir(name: &str) -> anyhow::Result<PathBuf> {
  let dir = std::env::home_dir()
    .context("find the home folder")?
    .join(".cache")
    .join(name);
  absolute_run_dir(&dir)
}

/// The log of a session, which its runs append to.
#[must_use]
pub fn log_path(session_dir: &Path) -> PathBuf {
  session_dir.join("log")
}

/// The log of the session that an MCP client created with the tool call `call`.
pub fn find_log(
  sessions_dir: &Path,
  call: &str,
) -> anyhow::Result<Option<PathBuf>> {
  let entries = match fs::read_dir(sessions_dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
    Err(error) => {
      return Err(error).with_context(|| format!("read {}", sessions_dir.display()));
    }
  };
  let end = format!(" for {call}\n");
  for entry in entries {
    let entry = entry.with_context(|| format!("read {}", sessions_dir.display()))?;
    let path = log_path(&entry.path());
    let log = match File::open(&path) {
      Ok(log) => log,
      Err(error)
        if matches!(
          error.kind(),
          io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
        ) =>
      {
        continue;
      }
      Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
    };
    let mut first = Vec::new();
    BufReader::new(log)
      .read_until(b'\n', &mut first)
      .with_context(|| format!("read {}", path.display()))?;
    if first.ends_with(end.as_bytes()) {
      return Ok(Some(path));
    }
  }
  Ok(None)
}

/// Answers a browser with the log from a position on, which is empty at its end.
pub fn log_response(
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

fn absolute_run_dir(log_dir: &Path) -> anyhow::Result<PathBuf> {
  std::path::absolute(log_dir)
    .with_context(|| format!("resolve the run folder {}", log_dir.display()))
}

#[cfg(unix)]
pub fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
  use std::os::unix::fs::DirBuilderExt;

  let mut builder = std::fs::DirBuilder::new();
  builder.recursive(true).mode(0o700);
  builder
    .create(dir)
    .with_context(|| format!("create {}", dir.display()))
}

#[cfg(not(unix))]
pub fn create_private_dir(dir: &Path) -> anyhow::Result<()> {
  std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))
}

pub(crate) struct LogFile {
  path: PathBuf,
  file: File,
  /// The streamed entry that is still open.
  stream: Option<(DeltaKind, Lines)>,
}

impl LogFile {
  pub(crate) fn open(path: PathBuf) -> anyhow::Result<LogFile> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).append(true);
    #[cfg(unix)]
    {
      use std::os::unix::fs::OpenOptionsExt;
      options.mode(0o600);
    }
    let mut file = options
      .open(&path)
      .with_context(|| format!("open {}", path.display()))?;
    // A server that was killed can leave an entry without its newline
    let cut_off =
      ends_inside_a_line(&mut file).with_context(|| format!("read {}", path.display()))?;
    let mut log = LogFile {
      path,
      file,
      stream: None,
    };
    if cut_off {
      log.write("\n")?;
    }
    Ok(log)
  }

  pub(crate) fn entry(
    &mut self,
    message: &str,
  ) -> anyhow::Result<()> {
    self.end_stream()?;
    let mut lines = Lines::default();
    let text = lines.indent(message);
    let end = if lines.at_start { "" } else { "\n" };
    self.write(&format!("{} {text}{end}", timestamp()?))
  }

  /// Extends the open entry of this kind, or starts one.
  pub(crate) fn delta(
    &mut self,
    kind: DeltaKind,
    text: &str,
    new_message: bool,
  ) -> anyhow::Result<()> {
    if let Some((open, lines)) = &mut self.stream
      && *open == kind
      && !new_message
    {
      let text = lines.indent(text);
      return self.write(&text);
    }
    self.end_stream()?;
    if text.is_empty() {
      return Ok(());
    }
    let mut lines = Lines::default();
    let text = lines.indent(text);
    self.write(&format!("{} [{}] {text}", timestamp()?, kind.label()))?;
    self.stream = Some((kind, lines));
    Ok(())
  }

  fn end_stream(&mut self) -> anyhow::Result<()> {
    match self.stream.take() {
      Some((_, lines)) if !lines.at_start => self.write("\n"),
      _ => Ok(()),
    }
  }

  fn write(
    &mut self,
    text: &str,
  ) -> anyhow::Result<()> {
    self
      .file
      .write_all(text.as_bytes())
      .with_context(|| format!("write {}", self.path.display()))
  }
}

fn ends_inside_a_line(file: &mut File) -> io::Result<bool> {
  if file.metadata()?.len() == 0 {
    return Ok(false);
  }
  file.seek(SeekFrom::End(-1))?;
  let mut last = [0];
  file.read_exact(&mut last)?;
  Ok(last != *b"\n")
}

/// Indents the lines after the first, so that none can pass for an entry. Keeps its place
/// between the parts of a streamed text.
#[derive(Default)]
struct Lines {
  at_start: bool,
  after_cr: bool,
}

impl Lines {
  fn indent(
    &mut self,
    text: &str,
  ) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
      let crlf = ch == '\n' && self.after_cr;
      self.after_cr = ch == '\r';
      if crlf {
        continue;
      }
      if matches!(ch, '\n' | '\r') {
        out.push('\n');
        self.at_start = true;
        continue;
      }
      if self.at_start {
        out.push_str("  ");
        self.at_start = false;
      }
      out.push(ch);
    }
    out
  }
}

fn timestamp() -> anyhow::Result<String> {
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .context("read the system clock")?;
  Ok(format_utc(now))
}

fn format_utc(since_epoch: Duration) -> String {
  let seconds = since_epoch.as_secs();
  let (year, month, day) = date(seconds / 86_400);
  let time = seconds % 86_400;
  let (hours, minutes, seconds) = (time / 3_600, time % 3_600 / 60, time % 60);
  format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}Z")
}

/// The Gregorian date, counted in 400-year eras of years that start in March:
/// <https://howardhinnant.github.io/date_algorithms.html#civil_from_days>
fn date(days_since_epoch: u64) -> (u64, u64, u64) {
  let days = days_since_epoch + 719_468;
  let day_of_era = days % 146_097;
  let year_of_era =
    (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
  let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
  let from_march = (5 * day_of_year + 2) / 153;
  let day = day_of_year - (153 * from_march + 2) / 5 + 1;
  let month = (from_march + 2) % 12 + 1;
  let year = days / 146_097 * 400 + year_of_era + u64::from(month <= 2);
  (year, month, day)
}

/// Deletes the logs of idle sessions that weren't written to for a week.
pub(crate) fn remove_old_logs(sessions_dir: &Path) {
  let entries = match fs::read_dir(sessions_dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return,
    Err(error) => {
      eprintln!("subagent-mcp: read {}: {error}", sessions_dir.display());
      return;
    }
  };
  for entry in entries {
    let removed = entry
      .map_err(anyhow::Error::from)
      .and_then(|entry| remove_old_log(&entry.path()));
    if let Err(error) = removed {
      eprintln!("subagent-mcp: remove an old log: {error:#}");
    }
  }
}

fn remove_old_log(session_dir: &Path) -> anyhow::Result<()> {
  let log = log_path(session_dir);
  if !is_old(&log)? {
    return Ok(());
  }
  let id = session_dir.file_name().unwrap_or_default();
  let _lock = lock_session(session_dir, &id.to_string_lossy()).map_err(anyhow::Error::msg)?;
  // A run can have used it until the lock was free
  if is_old(&log)? {
    fs::remove_file(&log).with_context(|| format!("remove {}", log.display()))?;
  }
  Ok(())
}

fn is_old(log: &Path) -> anyhow::Result<bool> {
  let modified = match fs::metadata(log).and_then(|log| log.modified()) {
    Ok(modified) => modified,
    Err(error)
      if matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
      ) =>
    {
      return Ok(false);
    }
    Err(error) => return Err(error).with_context(|| format!("read {}", log.display())),
  };
  Ok(modified.elapsed().is_ok_and(|age| age >= MAX_LOG_AGE))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn formats_utc_times() {
    let format = |seconds| format_utc(Duration::from_secs(seconds));
    assert_eq!(format(0), "1970-01-01T00:00:00Z");
    assert_eq!(format(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(format(1_798_772_712), "2027-01-01T03:05:12Z");
    assert_eq!(format(1_798_761_599), "2026-12-31T23:59:59Z");
  }

  #[test]
  fn turns_a_relative_run_dir_into_an_absolute_one() -> anyhow::Result<()> {
    let absolute = absolute_run_dir(Path::new("relative/run"))?;
    assert!(absolute.is_absolute(), "{}", absolute.display());
    assert!(absolute.ends_with("relative/run"), "{}", absolute.display());
    Ok(())
  }

  /// The log without the times of its entries.
  fn read(path: &Path) -> anyhow::Result<String> {
    let mut text = String::new();
    for line in fs::read_to_string(path)?.lines() {
      let line = match line.split_once("Z ") {
        Some((_, entry)) if !line.starts_with(' ') => entry,
        _ => line,
      };
      text.push_str(line);
      text.push('\n');
    }
    Ok(text)
  }

  #[test]
  fn joins_streamed_text_and_indents_its_lines() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("log");
    let mut log = LogFile::open(path.clone())?;
    log.delta(DeltaKind::Thinking, "hm", false)?;
    log.delta(DeltaKind::Text, "one\r", false)?;
    log.delta(DeltaKind::Text, "\ntwo\n", false)?;
    log.delta(DeltaKind::Text, "\nthree\rfour", false)?;
    log.entry("bash: ls")?;
    log.delta(DeltaKind::Text, "a\n", false)?;
    log.delta(DeltaKind::Text, "", true)?;
    log.delta(DeltaKind::Text, "b", false)?;
    log.entry("failed: c\nd")?;
    assert_eq!(
      read(&path)?,
      "[thinking] hm\n[text] one\n  two\n\n  three\n  four\nbash: ls\n[text] a\n[text] b\nfailed: c\n  d\n"
    );
    Ok(())
  }

  #[test]
  fn starts_a_new_line_after_an_entry_that_was_cut_off() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("log");
    LogFile::open(path.clone())?.delta(DeltaKind::Text, "cut", false)?;
    LogFile::open(path.clone())?.entry("started")?;
    LogFile::open(path.clone())?.entry("done")?;
    assert_eq!(read(&path)?, "[text] cut\nstarted\ndone\n");
    Ok(())
  }

  #[test]
  fn finds_the_log_of_the_session_a_call_created() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    assert_eq!(find_log(&sessions, "call_1")?, None);
    for (id, text) in [
      (
        "a",
        "T started by me (pid 1) for call_1\nT started by me (pid 1) for call_2\n",
      ),
      ("b", "T started by me (pid 1) for call_10\n"),
      ("c", "T started by me (pid 1)\n"),
    ] {
      let dir = sessions.join(id);
      fs::create_dir_all(&dir)?;
      fs::write(log_path(&dir), text)?;
    }
    fs::create_dir(sessions.join("no-log"))?;
    fs::write(sessions.join("file"), "")?;
    let created = log_path(&sessions.join("a"));
    assert_eq!(find_log(&sessions, "call_1")?, Some(created));
    assert_eq!(find_log(&sessions, "call_2")?, None);
    Ok(())
  }

  #[test]
  fn removes_only_old_logs_of_idle_sessions() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let old_time = SystemTime::now()
      .checked_sub(MAX_LOG_AGE)
      .context("a week ago")?;
    let session = |id: &str, old: bool| -> anyhow::Result<PathBuf> {
      let dir = root.path().join(id);
      fs::create_dir(&dir)?;
      let log = File::create(log_path(&dir))?;
      if old {
        log.set_modified(old_time)?;
      }
      Ok(dir)
    };
    let old = session("old", true)?;
    let recent = session("recent", false)?;
    let busy = session("busy", true)?;
    fs::write(old.join("meta.json"), "{}")?;
    fs::write(root.path().join("file"), "")?;
    let _lock = lock_session(&busy, "busy").map_err(anyhow::Error::msg)?;
    remove_old_logs(root.path());
    assert!(!log_path(&old).exists());
    assert!(old.join("meta.json").exists());
    assert!(log_path(&recent).exists());
    assert!(!recent.join("lock").exists());
    assert!(log_path(&busy).exists());
    Ok(())
  }
}
