use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;

use anyhow::Context;
use platform_subagent_mcp::log_path;
use platform_subagent_mcp::read_session_meta;
use platform_subagent_mcp::session_running;

use super::main::SessionMeta;
use super::main::find_session_file;
use super::tail::printable;

const TASK_CHARS: usize = 60;

pub struct Session {
  pub id: String,
  pub dir: PathBuf,
  pub meta: SessionMeta,
  pub active: SystemTime,
}

struct Row {
  id: String,
  running: bool,
  active: SystemTime,
  cwd: String,
  task: String,
}

/// The sessions in no particular order, without those that can't be read.
pub fn sessions(sessions_dir: &Path) -> anyhow::Result<Vec<Session>> {
  let mut sessions = Vec::new();
  match fs::read_dir(sessions_dir) {
    Ok(entries) => {
      for entry in entries {
        match entry
          .map_err(anyhow::Error::from)
          .and_then(|entry| session(&entry))
        {
          Ok(session) => sessions.extend(session),
          Err(error) => eprintln!("pi mcp: skip a session: {error:#}"),
        }
      }
    }
    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
    Err(error) => {
      return Err(error).with_context(|| format!("read {}", sessions_dir.display()));
    }
  }
  Ok(sessions)
}

/// Prints the sessions, running ones first, each part by ID.
pub fn list(
  sessions_dir: &Path,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let mut rows = Vec::new();
  for session in sessions(sessions_dir)? {
    match row(session) {
      Ok(row) => rows.push(row),
      Err(error) => eprintln!("pi mcp: skip a session: {error:#}"),
    }
  }
  if rows.is_empty() {
    writeln!(out, "No sessions.")?;
    return Ok(());
  }
  rows.sort_by(|a, b| (!a.running, &a.id).cmp(&(!b.running, &b.id)));
  let width = |column: fn(&Row) -> &str, title: &str| {
    let widths = rows.iter().map(|row| column(row).chars().count());
    widths.max().unwrap_or_default().max(title.len())
  };
  let ids = width(|row| &row.id, "SESSION");
  let cwds = width(|row| &row.cwd, "CWD");
  writeln!(
    out,
    "{:<ids$}  {:<7}  LAST ACTIVE  {:<cwds$}  TASK",
    "SESSION", "STATUS", "CWD"
  )?;
  for row in &rows {
    let status = if row.running { "running" } else { "idle" };
    let active = age(row.active.elapsed().unwrap_or_default());
    writeln!(
      out,
      "{:<ids$}  {status:<7}  {active:<11}  {:<cwds$}  {}",
      row.id, row.cwd, row.task
    )?;
  }
  Ok(())
}

/// `None` while the session is created or deleted.
fn session(entry: &fs::DirEntry) -> anyhow::Result<Option<Session>> {
  let dir = entry.path();
  let meta_path = dir.join("meta.json");
  if !meta_path.is_file() {
    return Ok(None);
  }
  let id = entry.file_name().to_string_lossy().into_owned();
  let meta = read_session_meta(&dir)?;
  let mut active = meta_path.metadata()?.modified()?;
  for file in [Some(log_path(&dir)), find_session_file(&dir, &id)?] {
    // Either can be missing: logs are cleaned up, and a new session has no conversation
    if let Some(Ok(file)) = file.map(fs::metadata) {
      active = active.max(file.modified()?);
    }
  }
  Ok(Some(Session {
    id,
    dir,
    meta,
    active,
  }))
}

fn row(session: Session) -> anyhow::Result<Row> {
  let label = &session.meta.label;
  let mut task: String = printable(label).chars().take(TASK_CHARS).collect();
  if label.chars().count() > TASK_CHARS {
    task.push_str("...");
  }
  Ok(Row {
    running: session_running(&session.dir)?,
    active: session.active,
    cwd: printable(&session.meta.cwd),
    task,
    id: session.id,
  })
}

fn age(age: Duration) -> String {
  match age.as_secs() {
    seconds @ 0..60 => format!("{seconds}s ago"),
    seconds @ 60..3_600 => format!("{}m ago", seconds / 60),
    seconds @ 3_600..86_400 => format!("{}h ago", seconds / 3_600),
    seconds => format!("{}d ago", seconds / 86_400),
  }
}

#[cfg(test)]
mod tests {
  use platform_subagent_mcp::lock_session;
  use platform_subagent_mcp::write_session_meta;

  use super::*;

  #[test]
  fn lists_running_sessions_first_and_sorts_by_id() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let show = || -> anyhow::Result<String> {
      let mut out = Vec::new();
      list(dir.path(), &mut out)?;
      Ok(String::from_utf8(out)?)
    };
    assert_eq!(show()?, "No sessions.\n");
    let now = SystemTime::now();
    for (id, minutes) in [
      ("2_b", 2),
      ("1_b", 125),
      ("2_a", 3),
      ("3_b", 1),
      ("3_a", 60 * 50),
    ] {
      let session = dir.path().join(id);
      fs::create_dir(&session)?;
      let meta = SessionMeta {
        cwd: "/work".to_owned(),
        model: "p/m".to_owned(),
        read_only: false,
        label: format!("{id}\u{1b} {}", "x".repeat(60)),
      };
      write_session_meta(&session, &meta)?;
      let active = now
        .checked_sub(Duration::from_secs(minutes * 60))
        .context("go back in time")?;
      for file in [session.join("meta.json"), log_path(&session)] {
        let file = fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(file)?;
        file.set_modified(active)?;
      }
    }
    fs::create_dir(dir.path().join("broken"))?;
    let lock = |id: &str| lock_session(&dir.path().join(id), id).map_err(anyhow::Error::msg);
    let _locks = (lock("3_b")?, lock("3_a")?);
    let task = "x".repeat(56);
    assert_eq!(
      show()?,
      format!(
        "SESSION  STATUS   LAST ACTIVE  CWD    TASK\n\
         3_a      running  2d ago       /work  3_a {task}...\n\
         3_b      running  1m ago       /work  3_b {task}...\n\
         1_b      idle     2h ago       /work  1_b {task}...\n\
         2_a      idle     3m ago       /work  2_a {task}...\n\
         2_b      idle     2m ago       /work  2_b {task}...\n"
      )
    );
    Ok(())
  }
}
