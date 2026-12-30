//! Paths inside a private Node.js install, kept in a folder of its own so it never conflicts
//! with a global Node.js or a version manager.
//!
//! ```text
//! <node_dir>/bin/node                    (Windows: <node_dir>/node.exe)
//! <node_dir>/lib/node_modules/<package>  (Windows: <node_dir>/node_modules/<package>)
//! ```

use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;

/// Where node and npm live inside a Node.js install.
fn bin_dir(node_dir: &Path) -> PathBuf {
  if cfg!(windows) {
    node_dir.to_path_buf()
  } else {
    node_dir.join("bin")
  }
}

/// The node executable of a Node.js install.
#[must_use]
pub fn node_exe(node_dir: &Path) -> PathBuf {
  if cfg!(windows) {
    bin_dir(node_dir).join("node.exe")
  } else {
    bin_dir(node_dir).join("node")
  }
}

/// Where npm puts global packages: `<prefix>/lib/node_modules`, except on
/// Windows where it's `<prefix>/node_modules`.
#[must_use]
pub fn modules_dir(node_dir: &Path) -> PathBuf {
  if cfg!(windows) {
    node_dir.join("node_modules")
  } else {
    node_dir.join("lib").join("node_modules")
  }
}

/// npm's own entry script, the same on every OS (no npm.cmd on Windows).
#[must_use]
pub fn npm_cli(node_dir: &Path) -> PathBuf {
  modules_dir(node_dir)
    .join("npm")
    .join("bin")
    .join("npm-cli.js")
}

/// The current PATH with this install's bin directory first.
pub fn path_with_bin(node_dir: &Path) -> anyhow::Result<OsString> {
  let current = env::var_os("PATH").unwrap_or_default();
  let paths = std::iter::once(bin_dir(node_dir)).chain(env::split_paths(&current));
  Ok(env::join_paths(paths)?)
}
