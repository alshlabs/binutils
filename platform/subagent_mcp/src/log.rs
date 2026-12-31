use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::Context;

/// The folder for logs and sessions: the environment variable `var`, or `~/.cache/<name>`.
pub fn run_dir(
  var: &str,
  name: &str,
) -> anyhow::Result<PathBuf> {
  let dir = match std::env::var_os(var).filter(|dir| !dir.is_empty()) {
    Some(dir) => PathBuf::from(dir),
    None => std::env::home_dir()
      .context("find the home folder")?
      .join(".cache")
      .join(name),
  };
  absolute_run_dir(&dir)
}

fn absolute_run_dir(log_dir: &Path) -> anyhow::Result<PathBuf> {
  std::path::absolute(log_dir)
    .with_context(|| format!("resolve the run folder {}", log_dir.display()))
}

pub fn prepare_log(log_dir: &Path) -> anyhow::Result<PathBuf> {
  create_private_dir(log_dir)?;
  let millis = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .context("read the system clock")?
    .as_millis();
  Ok(log_dir.join(format!("mcp-{millis}-{}.log", std::process::id())))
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

pub fn append_log(
  path: &Path,
  message: &str,
) -> anyhow::Result<()> {
  let now = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .context("read the system clock")?;
  let line = format!("{} {message}\n", clock_hms(now));
  let mut options = OpenOptions::new();
  options.create(true).append(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  let mut file = options
    .open(path)
    .with_context(|| format!("open {}", path.display()))?;
  file
    .write_all(line.as_bytes())
    .with_context(|| format!("write {}", path.display()))?;
  file
    .flush()
    .with_context(|| format!("flush {}", path.display()))
}

fn clock_hms(since_epoch: Duration) -> String {
  let seconds = since_epoch.as_secs();
  let day = seconds % 86_400;
  let hours = day / 3_600;
  let minutes = (day % 3_600) / 60;
  let seconds = day % 60;
  format!("{hours:02}:{minutes:02}:{seconds:02}Z")
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn formats_the_log_clock() {
    assert_eq!(clock_hms(Duration::from_secs(0)), "00:00:00Z");
    assert_eq!(clock_hms(Duration::from_secs(3661)), "01:01:01Z");
  }

  #[test]
  fn turns_a_relative_run_dir_into_an_absolute_one() -> anyhow::Result<()> {
    let absolute = absolute_run_dir(Path::new("relative/run"))?;
    assert!(absolute.is_absolute(), "{}", absolute.display());
    assert!(absolute.ends_with("relative/run"), "{}", absolute.display());
    Ok(())
  }
}
