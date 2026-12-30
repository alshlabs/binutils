use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;

/// The `file_name` in the outermost folder that has one, from `start` up.
pub fn find_outermost(
  start: &Path,
  file_name: &str,
) -> anyhow::Result<Option<PathBuf>> {
  let start = std::path::absolute(start).with_context(|| format!("resolve {}", start.display()))?;
  let mut found = None;
  for dir in start.ancestors() {
    let candidate = dir.join(file_name);
    if candidate.is_file() {
      found = Some(candidate);
    }
  }
  Ok(found)
}
