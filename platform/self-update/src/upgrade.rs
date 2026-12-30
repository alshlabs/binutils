use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use self_update::ReleaseAsset;
use self_update::backends::github;

const REPO_OWNER: &str = "alshlabs";
const REPO_NAME: &str = "portobello";

pub fn check_for_update(options: &UpgradeOptions<'_>) -> anyhow::Result<Option<semver::Version>> {
  if is_prerelease(options.current_version)? {
    return Ok(None);
  }

  let releases = configure(options).build()?.get_latest_release()?;

  let Some(release) = releases.latest() else {
    return Ok(None);
  };

  let current_version = semver::Version::parse(options.current_version)?;
  let remote_version = normalize_tag(release.version())?;

  if current_version < remote_version {
    return Ok(Some(remote_version));
  }

  Ok(None)
}

#[derive(Debug)]
pub enum UpgradeOutcome {
  Skip,
  Success,
}

#[derive(Debug)]
pub struct UpgradeOptions<'a> {
  pub bin_name: &'a str,
  pub current_version: &'a str,
}

pub fn try_upgrade(options: &UpgradeOptions<'_>) -> anyhow::Result<UpgradeOutcome> {
  if is_prerelease(options.current_version)? {
    return Ok(UpgradeOutcome::Skip);
  }

  let status = configure(options)
    .progress_callback(progress())
    .build()?
    .update()?;

  match status {
    self_update::VersionStatus::Updated(_) => Ok(UpgradeOutcome::Success),
    _ => Ok(UpgradeOutcome::Skip),
  }
}

fn configure(options: &UpgradeOptions<'_>) -> github::UpdateBuilder {
  let bin_name = options.bin_name.to_owned();
  let mut builder = github::Update::configure();
  builder
    .repo_owner(REPO_OWNER)
    .repo_name(REPO_NAME)
    .bin_name(options.bin_name)
    .current_version(options.current_version)
    .asset_matcher(move |assets| select_asset(&bin_name, assets))
    .unattended();

  builder
}

fn is_prerelease(version: &str) -> anyhow::Result<bool> {
  Ok(!semver::Version::parse(version)?.pre.is_empty())
}

fn normalize_tag(tag: &str) -> anyhow::Result<semver::Version> {
  let tag = tag.strip_prefix('v').unwrap_or(tag);
  Ok(semver::Version::parse(tag)?)
}

fn select_asset(
  bin_name: &str,
  assets: &[ReleaseAsset],
) -> Option<ReleaseAsset> {
  let os = match std::env::consts::OS {
    "windows" => &["win32", "windows", "win"][..],
    "macos" => &["macos", "darwin"][..],
    "linux" => &["linux"][..],
    _ => return None,
  };

  let arch = match std::env::consts::ARCH {
    "x86_64" => &["amd64", "x86_64"][..],
    "aarch64" => &["arm64", "aarch64"][..],
    _ => return None,
  };

  assets
    .iter()
    .find(|asset| {
      asset
        .name()
        .strip_prefix(bin_name)
        .and_then(|rest| rest.strip_prefix('-'))
        .and_then(|rest| rest.strip_suffix(".tar.gz"))
        .and_then(|rest| rest.split_once('-'))
        .is_some_and(|(asset_os, asset_arch)| os.contains(&asset_os) && arch.contains(&asset_arch))
    })
    .cloned()
}

fn progress() -> impl Fn(u64, Option<u64>) + Send + Sync + 'static {
  let started = AtomicBool::new(false);
  let reported = AtomicU64::new(0);

  move |downloaded, total| {
    if !started.swap(true, Ordering::Relaxed) {
      println!("0%");
    }

    let Some(total) = total.filter(|total| *total > 0) else {
      return;
    };

    let step = (downloaded * 4 / total).min(4);
    if step > reported.load(Ordering::Relaxed) {
      reported.store(step, Ordering::Relaxed);
      println!("{}%", step * 25);
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn selects_only_the_asset_of_the_same_binary() {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    let asset = |bin: &str| ReleaseAsset::new(format!("{bin}-{os}-{arch}.tar.gz"), "");
    let assets = [asset("portobello"), asset("pi-subagent-mcp"), asset("pi")];

    let selected = |bin| select_asset(bin, &assets).map(|asset| asset.name().to_owned());
    assert_eq!(selected("pi"), Some(format!("pi-{os}-{arch}.tar.gz")));
    assert_eq!(selected("claude"), None);
  }
}
