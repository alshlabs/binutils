use std::fs;
use std::io;
use std::path::Path;
use std::time::Duration;
use std::time::SystemTime;

use anyhow::Context;

const MAX_AGE: Duration = Duration::from_hours(30 * 24);

/// Deletes the folders in which nothing was written for 30 days. The review loop skill keeps the
/// notes of a plan there, and deletes them itself once the plan is finished.
pub fn remove_old_notes(notes_dir: &Path) {
  let entries = match fs::read_dir(notes_dir) {
    Ok(entries) => entries,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return,
    Err(error) => {
      eprintln!("pi mcp: read {}: {error}", notes_dir.display());
      return;
    }
  };
  for entry in entries {
    let removed = entry
      .map_err(anyhow::Error::from)
      .and_then(|entry| remove_if_old(&entry));
    if let Err(error) = removed {
      eprintln!("pi mcp: remove old notes: {error:#}");
    }
  }
}

fn remove_if_old(entry: &fs::DirEntry) -> anyhow::Result<()> {
  let path = entry.path();
  if !entry.file_type()?.is_dir() {
    return Ok(());
  }
  let modified = last_modified(&path)?;
  if modified.elapsed().is_ok_and(|age| age >= MAX_AGE) {
    fs::remove_dir_all(&path).with_context(|| format!("delete {}", path.display()))?;
  }
  Ok(())
}

/// The newest time of the folder and everything in it.
fn last_modified(dir: &Path) -> anyhow::Result<SystemTime> {
  let read = || format!("read {}", dir.display());
  let mut newest = fs::metadata(dir)
    .and_then(|dir| dir.modified())
    .with_context(read)?;
  for entry in fs::read_dir(dir).with_context(read)? {
    let entry = entry.with_context(read)?;
    let metadata = entry.metadata().with_context(read)?;
    let modified = if metadata.is_dir() {
      last_modified(&entry.path())?
    } else {
      metadata.modified().with_context(read)?
    };
    newest = newest.max(modified);
  }
  Ok(newest)
}

// Windows can't open a folder to set its time
#[cfg(all(test, unix))]
mod tests {
  use std::fs::File;

  use super::*;

  #[test]
  fn removes_only_folders_without_recent_changes() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let notes = root.path().join("notes");
    remove_old_notes(&notes);
    let old_time = SystemTime::now()
      .checked_sub(MAX_AGE)
      .context("30 days ago")?;
    for plan in ["old", "active"] {
      let tasks = notes.join(plan).join("tasks");
      fs::create_dir_all(&tasks)?;
      fs::write(tasks.join("1.md"), "")?;
      if plan == "old" {
        File::open(tasks.join("1.md"))?.set_modified(old_time)?;
      }
      File::open(&tasks)?.set_modified(old_time)?;
      File::open(notes.join(plan))?.set_modified(old_time)?;
    }
    fs::write(notes.join("file"), "")?;
    File::open(notes.join("file"))?.set_modified(old_time)?;
    remove_old_notes(&notes);
    assert!(!notes.join("old").exists());
    assert!(notes.join("active").join("tasks").join("1.md").exists());
    assert!(notes.join("file").exists());
    Ok(())
  }
}
