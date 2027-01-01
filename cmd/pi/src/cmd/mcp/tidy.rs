use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;

use anyhow::Context;
use platform_subagent_mcp::lock_session;
use platform_subagent_mcp::session_running;

/// Deletes the sessions that aren't running, with their conversations.
pub fn tidy(
  sessions_dir: &Path,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let mut deleted = 0_usize;
  let mut running = 0_usize;
  let mut failed = 0_usize;
  match fs::read_dir(sessions_dir) {
    Ok(entries) => {
      for entry in entries {
        let dir = entry
          .with_context(|| format!("read {}", sessions_dir.display()))?
          .path();
        // A session that is being created is locked before it has this file
        if !dir.join("meta.json").is_file() {
          continue;
        }
        match delete_idle(&dir) {
          Ok(true) => deleted = deleted.saturating_add(1),
          Ok(false) => running = running.saturating_add(1),
          Err(error) => {
            failed = failed.saturating_add(1);
            eprintln!("pi mcp: {error:#}");
          }
        }
      }
    }
    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
    Err(error) => {
      return Err(error).with_context(|| format!("read {}", sessions_dir.display()));
    }
  }
  writeln!(out, "Deleted sessions: {deleted}, still running: {running}")?;
  anyhow::ensure!(failed == 0, "sessions that couldn't be deleted: {failed}");
  Ok(())
}

/// False if the session is running.
fn delete_idle(dir: &Path) -> anyhow::Result<bool> {
  if session_running(dir)? {
    return Ok(false);
  }
  let id = dir.file_name().unwrap_or_default().to_string_lossy();
  // Held until it is gone, so that no run can start in it
  let _lock = lock_session(dir, &id).map_err(anyhow::Error::msg)?;
  fs::remove_dir_all(dir).with_context(|| format!("delete {}", dir.display()))?;
  Ok(true)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn deletes_only_idle_sessions() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let sessions = root.path().join("sessions");
    let run = || -> anyhow::Result<String> {
      let mut out = Vec::new();
      tidy(&sessions, &mut out)?;
      Ok(String::from_utf8(out)?)
    };
    assert_eq!(run()?, "Deleted sessions: 0, still running: 0\n");
    for id in ["1_idle", "1_busy", "session-old"] {
      let dir = sessions.join(id);
      fs::create_dir_all(&dir)?;
      fs::write(dir.join("meta.json"), "{}")?;
      fs::write(dir.join(format!("x_{id}.jsonl")), "")?;
    }
    fs::create_dir(sessions.join("1_starting"))?;
    let lock = lock_session(&sessions.join("1_busy"), "1_busy").map_err(anyhow::Error::msg)?;
    assert_eq!(run()?, "Deleted sessions: 2, still running: 1\n");
    let mut left = Vec::new();
    for entry in fs::read_dir(&sessions)? {
      left.push(entry?.file_name());
    }
    left.sort();
    assert_eq!(left, ["1_busy", "1_starting"]);
    assert!(sessions.join("1_busy").join("x_1_busy.jsonl").exists());
    drop(lock);
    assert_eq!(run()?, "Deleted sessions: 1, still running: 0\n");
    Ok(())
  }
}
