use std::path::Path;

use anyhow::Context;

use super::path_ext::find_outermost;

/// The `package.edition` of the `Cargo.toml` that applies to `start`, when it sets one.
pub fn read_edition(start: &Path) -> anyhow::Result<Option<String>> {
  let path = find_outermost(start, "Cargo.toml")?.context("Unable to find Cargo.toml")?;
  let text = std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
  let manifest: toml::Table =
    toml::from_str(&text).with_context(|| format!("read {}", path.display()))?;
  Ok(
    manifest
      .get("package")
      .and_then(|package| package.get("edition"))
      .and_then(toml::Value::as_str)
      .map(str::to_owned),
  )
}
