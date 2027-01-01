use std::env;
use std::fs;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;

const SKILL_NAME: &str = "pi-subagent-review-loop";
const SKILL: &str = include_str!("./skills/pi-subagent-review-loop/SKILL.md");

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum Harness {
  Claude,
}

/// Installs the skill that delegates work to pi for the user of a harness.
pub fn install(
  harness: Harness,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  match harness {
    Harness::Claude => {
      install_skill(&claude_dir()?, platform_prompt::confirm, out)?;
      writeln!(
        out,
        "It needs the pi MCP server. To add it: claude mcp add --scope user pi -- pi --mode mcp"
      )?;
    }
  }
  Ok(())
}

fn claude_dir() -> anyhow::Result<PathBuf> {
  match env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
    Some(dir) => Ok(dir.into()),
    None => Ok(
      env::home_dir()
        .context("find the home folder")?
        .join(".claude"),
    ),
  }
}

fn install_skill(
  claude_dir: &Path,
  confirm: impl FnOnce(&str) -> anyhow::Result<bool>,
  out: &mut impl Write,
) -> anyhow::Result<()> {
  let dir = claude_dir.join("skills").join(SKILL_NAME);
  let path = dir.join("SKILL.md");
  match fs::read(&path) {
    Ok(installed) if installed == SKILL.as_bytes() => {
      writeln!(out, "/{SKILL_NAME} is up to date: {}", path.display())?;
      return Ok(());
    }
    Ok(_) => {
      if !confirm(&format!("{} is different. Replace it?", path.display()))? {
        writeln!(out, "Kept {}", path.display())?;
        return Ok(());
      }
    }
    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
    Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
  }
  fs::create_dir_all(&dir).with_context(|| format!("create {}", dir.display()))?;
  fs::write(&path, SKILL).with_context(|| format!("write {}", path.display()))?;
  writeln!(out, "Installed /{SKILL_NAME}: {}", path.display())?;
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn installs_the_skill_and_asks_before_replacing_another() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("skills").join(SKILL_NAME).join("SKILL.md");
    let install = |answer: Option<bool>| -> anyhow::Result<String> {
      let mut out = Vec::new();
      let confirm = |_: &str| answer.context("asked");
      install_skill(dir.path(), confirm, &mut out)?;
      Ok(String::from_utf8(out)?)
    };
    assert!(install(None)?.starts_with("Installed"));
    assert_eq!(fs::read_to_string(&path)?, SKILL);
    assert!(install(None)?.contains("is up to date"));

    fs::write(&path, "mine")?;
    assert!(install(Some(false))?.starts_with("Kept"));
    assert_eq!(fs::read_to_string(&path)?, "mine");
    assert!(install(Some(true))?.starts_with("Installed"));
    assert_eq!(fs::read_to_string(&path)?, SKILL);
    Ok(())
  }
}
