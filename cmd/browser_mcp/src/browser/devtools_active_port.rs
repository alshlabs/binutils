use std::path::Path;
use std::path::PathBuf;

use crate::browser::Channel;

pub fn chrome_user_data_dir(channel: Channel) -> anyhow::Result<PathBuf> {
  let dir = chrome_user_data_dir_candidates(channel)
    .into_iter()
    .find(|path| path.is_dir())
    .ok_or_else(|| {
      anyhow::anyhow!(
        "could not find a Google Chrome user data directory; enable remote debugging in the running Chrome instance at chrome://inspect/#remote-debugging"
      )
    })?;

  Ok(dir)
}

// Chrome launched without an explicit `--remote-debugging-port` writes the port
// it chose to `DevToolsActivePort` inside its profile, which is the only way to
// reach an instance that is already running.
pub fn devtools_active_port_ws_url(user_data_dir: &Path) -> anyhow::Result<String> {
  let port_path = user_data_dir.join("DevToolsActivePort");

  let content = std::fs::read_to_string(&port_path).map_err(|error| {
    anyhow::anyhow!(
      "could not read {}: {error}; check that Chrome is running and that remote debugging is enabled by going to chrome://inspect/#remote-debugging",
      port_path.display()
    )
  })?;

  let mut lines = content
    .lines()
    .map(str::trim)
    .filter(|line| !line.is_empty());
  let port = lines.next().unwrap_or_default();
  let path = lines.next().unwrap_or_default();

  let port = port
    .parse::<u16>()
    .map_err(|_| anyhow::anyhow!("invalid port '{port}' in {}", port_path.display()))?;

  if port == 0 || path.is_empty() {
    return Err(anyhow::anyhow!(
      "invalid DevToolsActivePort '{content}' in {}",
      port_path.display()
    ));
  }

  Ok(format!("ws://127.0.0.1:{port}{path}"))
}

#[cfg(target_os = "macos")]
fn chrome_user_data_dir_candidates(channel: Channel) -> Vec<PathBuf> {
  let vendor = match channel {
    Channel::Stable => "Google/Chrome",
    Channel::Beta => "Google/Chrome Beta",
    Channel::Dev => "Google/Chrome Dev",
    Channel::Canary => "Google/Chrome Canary",
  };

  let mut candidates = vec![PathBuf::from("/Library/Application Support").join(vendor)];

  if let Some(home) = std::env::var_os("HOME") {
    candidates.push(
      PathBuf::from(home)
        .join("Library/Application Support")
        .join(vendor),
    );
  }

  if channel == Channel::Stable {
    candidates.push(PathBuf::from("/Library/Application Support/Chromium"));
    if let Some(home) = std::env::var_os("HOME") {
      candidates.push(PathBuf::from(home).join("Library/Application Support/Chromium"));
    }
  }

  candidates
}

#[cfg(target_os = "windows")]
fn chrome_user_data_dir_candidates(channel: Channel) -> Vec<PathBuf> {
  let local_app_data = std::env::var_os("LOCALAPPDATA")
    .map(PathBuf::from)
    .or_else(|| {
      std::env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join("AppData").join("Local"))
    })
    .unwrap_or_else(|| PathBuf::from("C:\\Program Files").join("..").join("Users"));

  let dir = match channel {
    Channel::Stable => "Chrome",
    Channel::Beta => "Chrome Beta",
    Channel::Dev => "Chrome Dev",
    Channel::Canary => "Chrome SxS",
  };

  let mut candidates = vec![local_app_data.join("Google").join(dir).join("User Data")];

  if channel == Channel::Stable {
    candidates.push(local_app_data.join("Chromium").join("User Data"));
  }

  candidates
}

#[cfg(target_os = "linux")]
fn chrome_user_data_dir_candidates(channel: Channel) -> Vec<PathBuf> {
  let dir = match channel {
    Channel::Stable => "google-chrome",
    Channel::Beta => "google-chrome-beta",
    Channel::Dev => "google-chrome-unstable",
    Channel::Canary => "google-chrome-canary",
  };

  let mut candidates = vec![PathBuf::from("/config").join(dir)];

  if let Some(home) = std::env::var_os("HOME") {
    candidates.push(PathBuf::from(home).join(".config").join(dir));
  }

  if channel == Channel::Stable {
    candidates.push(PathBuf::from("/config/chromium"));
    if let Some(home) = std::env::var_os("HOME") {
      candidates.push(PathBuf::from(home).join(".config/chromium"));
    }
  }

  candidates
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn chrome_user_data_dir_candidates(_channel: Channel) -> Vec<PathBuf> {
  Vec::new()
}
