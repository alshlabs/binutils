use std::fs;
use std::fs::File;
use std::fs::OpenOptions;
use std::fs::TryLockError;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::log::create_private_dir;
use crate::server::RunFailure;
use crate::server::RunInput;

const META_FILE: &str = "meta.json";
const LOCK_FILE: &str = "lock";

fn session_meta_path(dir: &Path) -> PathBuf {
  dir.join(META_FILE)
}

/// Session ids become folder names, so they can't hold separators or `..`.
#[must_use]
pub fn valid_session_id(id: &str) -> bool {
  let ends = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
  id.len() <= 128
    && ends(id.chars().next())
    && ends(id.chars().last())
    && id
      .chars()
      .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    && !id.contains("..")
}

pub fn read_session_meta<M: DeserializeOwned>(dir: &Path) -> anyhow::Result<M> {
  let path = session_meta_path(dir);
  let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
  serde_json::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

pub fn write_session_meta(
  dir: &Path,
  meta: &impl Serialize,
) -> anyhow::Result<()> {
  let path = session_meta_path(dir);
  let mut options = OpenOptions::new();
  options.create(true).truncate(true).write(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  let mut file = options
    .open(&path)
    .with_context(|| format!("open {}", path.display()))?;
  let text = serde_json::to_vec(meta).context("encode session metadata")?;
  file
    .write_all(&text)
    .with_context(|| format!("write {}", path.display()))?;
  file
    .sync_all()
    .with_context(|| format!("flush {}", path.display()))
}

/// Creates a private folder with a new session id as its name. Ids start with the pid of this
/// server, so that its sessions sort together.
pub fn create_session_dir(sessions_dir: &Path) -> anyhow::Result<(String, PathBuf)> {
  create_private_dir(sessions_dir)?;
  let prefix = format!("{}_", std::process::id());
  let mut builder = tempfile::Builder::new();
  builder.prefix(&prefix).rand_bytes(12);
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    builder.permissions(fs::Permissions::from_mode(0o700));
  }
  let temp = builder
    .tempdir_in(sessions_dir)
    .with_context(|| format!("create a session folder in {}", sessions_dir.display()))?;
  let dir = temp.keep();
  let id = dir
    .file_name()
    .and_then(|name| name.to_str())
    .map(str::to_owned)
    .ok_or_else(|| anyhow::anyhow!("session folder has no UTF-8 name"))?;
  if !valid_session_id(&id) {
    anyhow::bail!("created session folder has an invalid id: {id}");
  }
  Ok((id, dir))
}

pub fn remove_session_dir(dir: &Path) {
  if let Err(error) = fs::remove_dir_all(dir) {
    eprintln!(
      "subagent-mcp: remove session folder {}: {error}",
      dir.display()
    );
  }
}

/// A locked session; dropping it unlocks the session.
#[derive(Debug)]
pub struct SessionLock(File);

impl Drop for SessionLock {
  /// Closing the file isn't enough: a process that is being started can briefly hold a copy.
  fn drop(&mut self) {
    if let Err(error) = self.0.unlock() {
      eprintln!("subagent-mcp: unlock a session: {error}");
    }
  }
}

pub fn lock_session(
  dir: &Path,
  id: &str,
) -> Result<SessionLock, String> {
  let lock = open_lock(dir).map_err(|error| format!("lock session {id}: {error:#}"))?;
  match lock.try_lock() {
    Ok(()) => Ok(SessionLock(lock)),
    Err(TryLockError::WouldBlock) => Err(format!("session {id} is busy")),
    Err(TryLockError::Error(error)) => Err(format!("lock session {id}: {error}")),
  }
}

/// Whether a run holds the session's lock. That holds for no longer than the run's server lives.
pub fn session_running(dir: &Path) -> anyhow::Result<bool> {
  let path = dir.join(LOCK_FILE);
  let lock = match File::open(&path) {
    Ok(lock) => lock,
    Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
    Err(error) => return Err(error).with_context(|| format!("open {}", path.display())),
  };
  match lock.try_lock_shared() {
    Ok(()) => lock
      .unlock()
      .map(|()| false)
      .with_context(|| format!("unlock {}", path.display())),
    Err(TryLockError::WouldBlock) => Ok(true),
    Err(TryLockError::Error(error)) => {
      Err(error).with_context(|| format!("check the lock {}", path.display()))
    }
  }
}

fn open_lock(dir: &Path) -> anyhow::Result<File> {
  let path = dir.join(LOCK_FILE);
  let mut options = OpenOptions::new();
  options.create(true).read(true).write(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  options
    .open(&path)
    .with_context(|| format!("open {}", path.display()))
}

/// Refuses input that differs from what was fixed when the session was created.
pub fn check_fixed(
  id: &str,
  input: &RunInput,
  cwd: &str,
  read_only: bool,
  model: Option<&str>,
) -> Result<(), String> {
  if let Some(wanted) = input.cwd.as_deref().filter(|cwd| !cwd.is_empty()) {
    let wanted = normalize_cwd(Path::new(wanted))
      .map(|path| path.to_string_lossy().into_owned())
      .map_err(|error| format!("session {id}: {error}"))?;
    if wanted != cwd {
      return Err(format!(
        "cwd does not match session {id}: stored {cwd}, given {wanted}"
      ));
    }
  }
  if let Some(wanted) = input.read_only
    && wanted != read_only
  {
    return Err(format!(
      "read_only does not match session {id}: stored {read_only}, given {wanted}"
    ));
  }
  if let Some(wanted) = input.model.as_deref()
    && Some(wanted) != model
  {
    return Err(format!(
      "model does not match session {id}: stored {}, given {wanted}",
      model.unwrap_or("the agent's default")
    ));
  }
  Ok(())
}

/// The folder to run in: `cwd`, else the project of the MCP client, else this process's.
pub fn resolve_cwd(cwd: Option<String>) -> Result<PathBuf, RunFailure> {
  let raw = if let Some(cwd) = cwd.filter(|cwd| !cwd.is_empty()) {
    PathBuf::from(cwd)
  } else if let Some(dir) = std::env::var_os("CLAUDE_PROJECT_DIR").filter(|dir| !dir.is_empty()) {
    PathBuf::from(dir)
  } else {
    std::env::current_dir()
      .map_err(|error| RunFailure::Message(format!("get current directory: {error}")))?
  };
  normalize_cwd(&raw).map_err(RunFailure::Message)
}

pub fn normalize_cwd(raw: &Path) -> Result<PathBuf, String> {
  let absolute =
    std::path::absolute(raw).map_err(|error| format!("resolve cwd {}: {error}", raw.display()))?;
  Ok(dunce::canonicalize(&absolute).unwrap_or(absolute))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn an_empty_cwd_is_the_default() {
    let default = resolve_cwd(None).ok();
    assert!(default.is_some());
    assert_eq!(resolve_cwd(Some(String::new())).ok(), default);
  }

  #[test]
  fn validates_session_ids_and_rejects_traversal() {
    assert!(valid_session_id("a"));
    assert!(valid_session_id("a.b_c-1"));
    assert!(valid_session_id(&"a".repeat(128)));
    for bad in [
      "",
      "-a",
      "a-",
      ".a",
      "a/b",
      "a\\b",
      "../a",
      "a..b",
      "a b",
      &"a".repeat(129),
    ] {
      assert!(!valid_session_id(bad), "{bad}");
    }
  }

  #[test]
  fn unlocks_even_while_a_copy_of_the_file_is_open() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let lock = lock_session(dir.path(), "a").map_err(anyhow::Error::msg)?;
    let busy = lock_session(dir.path(), "a").err();
    assert_eq!(busy.as_deref(), Some("session a is busy"));
    let copy = lock.0.try_clone()?;
    drop(lock);
    assert!(lock_session(dir.path(), "a").is_ok());
    drop(copy);
    Ok(())
  }
}
