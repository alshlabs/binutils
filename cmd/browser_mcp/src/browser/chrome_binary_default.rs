use std::path::PathBuf;

use crate::browser::Channel;

pub fn chrome_binary_default(channel: Channel) -> anyhow::Result<PathBuf> {
  chrome_binary_candidates(channel)
    .into_iter()
    .find(|path| path.is_file())
    .ok_or_else(|| {
      anyhow::anyhow!(
        "could not find a Google Chrome {} installation; pass --chrome-binary-path or set CHROME_BINARY_PATH",
        channel.name()
      )
    })
}

#[cfg(target_os = "macos")]
fn chrome_binary_candidates(channel: Channel) -> Vec<PathBuf> {
  let app = match channel {
    Channel::Stable => "Google Chrome",
    Channel::Beta => "Google Chrome Beta",
    Channel::Dev => "Google Chrome Dev",
    Channel::Canary => "Google Chrome Canary",
  };
  let mut candidates = vec![PathBuf::from(format!(
    "/Applications/{app}.app/Contents/MacOS/{app}"
  ))];

  if let Some(home) = std::env::var_os("HOME") {
    candidates
      .push(PathBuf::from(home).join(format!("Applications/{app}.app/Contents/MacOS/{app}")));
  }

  if channel == Channel::Stable {
    candidates.push(PathBuf::from(
      "/Applications/Chromium.app/Contents/MacOS/Chromium",
    ));
  }

  candidates
}

#[cfg(target_os = "windows")]
fn chrome_binary_candidates(channel: Channel) -> Vec<PathBuf> {
  let installs: &[&str] = match channel {
    Channel::Stable => &[
      "Google\\Chrome\\Application\\chrome.exe",
      "Chromium\\Application\\chrome.exe",
    ],
    Channel::Beta => &["Google\\Chrome Beta\\Application\\chrome.exe"],
    Channel::Dev => &["Google\\Chrome Dev\\Application\\chrome.exe"],
    Channel::Canary => &["Google\\Chrome SxS\\Application\\chrome.exe"],
  };

  [
    std::env::var_os("PROGRAMFILES"),
    std::env::var_os("PROGRAMFILES(X86)"),
    std::env::var_os("LOCALAPPDATA"),
  ]
  .into_iter()
  .flatten()
  .flat_map(|root| {
    installs
      .iter()
      .map(move |install| PathBuf::from(&root).join(install))
  })
  .collect()
}

#[cfg(target_os = "linux")]
fn chrome_binary_candidates(channel: Channel) -> Vec<PathBuf> {
  let names: &[&str] = match channel {
    Channel::Stable => &[
      "/usr/bin/google-chrome",
      "/usr/bin/google-chrome-stable",
      "/usr/bin/chromium",
      "/usr/bin/chromium-browser",
      "/snap/bin/chromium",
      "/usr/local/bin/google-chrome",
      "/usr/local/bin/chromium",
      "/opt/google/chrome/google-chrome",
    ],
    Channel::Beta => &[
      "/usr/bin/google-chrome-beta",
      "/opt/google/chrome-beta/chrome",
    ],
    Channel::Dev => &[
      "/usr/bin/google-chrome-unstable",
      "/opt/google/chrome-unstable/chrome",
    ],
    Channel::Canary => &[
      "/usr/bin/google-chrome-canary",
      "/opt/google/chrome-canary/chrome",
    ],
  };

  names.iter().map(PathBuf::from).collect()
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn chrome_binary_candidates(_channel: Channel) -> Vec<PathBuf> {
  Vec::new()
}
