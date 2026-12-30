use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;

use super::path_ext::find_outermost;

pub struct RustfmtToml {
  path: PathBuf,
  options: Vec<(String, String)>,
}

/// Holds the config under another name until dropped.
pub struct HiddenConfig {
  path: PathBuf,
  hidden: PathBuf,
}

impl RustfmtToml {
  pub fn find(start: &Path) -> anyhow::Result<Self> {
    let path = match find_outermost(start, ".rustfmt.toml")? {
      Some(path) => path,
      None => find_outermost(start, "rustfmt.toml")?
        .context("Unable to find .rustfmt.toml or rustfmt.toml")?,
    };
    let text =
      std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let config: toml::Table =
      toml::from_str(&text).with_context(|| format!("read {}", path.display()))?;

    let mut options = Vec::new();
    for (key, value) in config {
      let value = match value {
        toml::Value::String(v) => v,
        toml::Value::Integer(v) => v.to_string(),
        toml::Value::Float(v) => v.to_string(),
        toml::Value::Boolean(v) => v.to_string(),
        toml::Value::Datetime(v) => v.to_string(),
        toml::Value::Array(_) => anyhow::bail!("Unsupported config type: Array ({key})"),
        toml::Value::Table(_) => anyhow::bail!("Unsupported config type: Table ({key})"),
      };
      options.push((key, value));
    }

    Ok(Self { path, options })
  }

  /// The options as `--config key=value` arguments.
  pub fn args(&self) -> Vec<String> {
    let mut args = Vec::new();
    for (key, value) in &self.options {
      args.push("--config".to_owned());
      args.push(format!("{key}={value}"));
    }
    args
  }

  /// Renames the config, because rustfmt finds it by itself and rejects unstable options in it
  /// unless it is a nightly build.
  pub fn hide(&self) -> anyhow::Result<HiddenConfig> {
    let hidden = self.path.with_file_name("_rustfmt.toml");
    std::fs::rename(&self.path, &hidden)
      .with_context(|| format!("rename {} to {}", self.path.display(), hidden.display()))?;
    Ok(HiddenConfig {
      path: self.path.clone(),
      hidden,
    })
  }
}

impl Drop for HiddenConfig {
  fn drop(&mut self) {
    if let Err(err) = std::fs::rename(&self.hidden, &self.path) {
      eprintln!(
        "Unable to rename {} back to {}: {err}",
        self.hidden.display(),
        self.path.display()
      );
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn hides_the_config_until_the_guard_is_dropped() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("rustfmt.toml");
    std::fs::write(&path, "tab_spaces = 2\nimports_granularity = \"Item\"\n")?;

    let config = RustfmtToml::find(dir.path())?;
    let mut args = config.args();
    args.sort();
    assert_eq!(
      args,
      [
        "--config",
        "--config",
        "imports_granularity=Item",
        "tab_spaces=2"
      ]
    );

    let hidden = config.hide()?;
    assert!(!path.exists());
    drop(hidden);
    assert!(path.exists());
    Ok(())
  }
}
