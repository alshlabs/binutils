//! `<bin> self-update` replaces the running binary with the one in its latest `<bin>-v<version>` release.

use std::io::ErrorKind;
use std::path::Path;

use anyhow::Context;

use crate::upgrade::UpgradeOptions;
use crate::upgrade::UpgradeOutcome;
use crate::upgrade::check_for_update;
use crate::upgrade::try_upgrade;

/// Update this binary itself, not the tool it runs
#[derive(Debug, clap::Parser)]
#[command(name = "self-update")]
pub struct SelfUpdateCommand {
  /// Only report whether an update is available, without installing it
  #[arg(long)]
  check: bool,
}

pub fn main(
  bin_name: &str,
  current_version: &str,
  args: &SelfUpdateCommand,
) -> anyhow::Result<()> {
  let options = UpgradeOptions {
    bin_name,
    current_version,
  };

  if args.check {
    if let Some(version) =
      check_for_update(&options).with_context(|| format!("check for a {bin_name} update"))?
    {
      println!("Update available: {current_version} -> {version}");
    } else {
      println!("Already on the latest version ({current_version})");
    }
    return Ok(());
  }

  // Homebrew and Scoop run it through links, and the marker is next to the real file.
  let exe = std::env::current_exe()
    .and_then(|exe| exe.canonicalize())
    .context("find the running binary")?;
  if let Some(command) = managed_by(bin_name, &exe)? {
    anyhow::bail!("{bin_name} was installed by a package manager; to update it, run: {command}");
  }

  println!("Starting Self Upgrade");

  match try_upgrade(&options).context("self-update")? {
    UpgradeOutcome::Skip => {
      println!("Already on the latest version ({current_version})");
    }
    UpgradeOutcome::Success => {
      println!("Upgrade complete");
    }
  }

  Ok(())
}

/// The command that updates this install, from the marker a package manager's package adds.
fn managed_by(
  bin_name: &str,
  exe: &Path,
) -> anyhow::Result<Option<String>> {
  let dir = exe.with_file_name("");
  let marker = if cfg!(windows) {
    dir.join("managed-by")
  } else {
    dir.join("../share").join(bin_name).join("managed-by")
  };

  match std::fs::read_to_string(&marker) {
    Ok(command) => Ok(Some(command.trim().to_owned())),
    Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
      Ok(None)
    }
    Err(error) => Err(error).with_context(|| format!("read {}", marker.display())),
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn reads_the_upgrade_command_of_a_package_manager() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let (exe, marker) = if cfg!(windows) {
      (root.join("rrm.exe"), root.join("managed-by"))
    } else {
      (root.join("bin/rrm"), root.join("share/rrm/managed-by"))
    };
    std::fs::create_dir_all(exe.with_file_name(""))?;
    std::fs::create_dir_all(marker.with_file_name(""))?;

    assert_eq!(managed_by("rrm", &exe)?, None);
    std::fs::write(&marker, "brew upgrade rrm\n")?;
    assert_eq!(
      managed_by("rrm", &exe)?.as_deref(),
      Some("brew upgrade rrm")
    );
    Ok(())
  }
}
