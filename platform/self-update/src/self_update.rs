//! `<bin> self-update` replaces the running binary with the one in its latest `<bin>-v<version>` release.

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
