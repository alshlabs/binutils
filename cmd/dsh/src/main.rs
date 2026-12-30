//! Runs the `DeepSeek` Harness CLI (`dsh`) with the Node.js and pnpm it ships with,
//! forwarding all arguments.
//!
//! The release archive holds everything, and works from any folder:
//!
//! ```text
//! bin/dsh                                            (this binary)
//! lib/nodejs/bin/node                                (Windows: lib/nodejs/node.exe)
//! lib/nodejs/lib/node_modules/@deepseek-ai/dsh       (the harness)
//! lib/nodejs/lib/node_modules/pnpm                   (Windows: lib/nodejs/node_modules/...)
//! ```
//!
//! User config (profiles, credentials) stays in `$DSH_HOME`, which dsh itself defaults to
//! `~/.dsh`.
//!
//! `dsh portable <node|npm|pnpm> ...` runs the bundled tools directly. Everything else goes to
//! the harness, so `dsh update` would boot a profile named "update". There is no
//! `self-update`: a new version is installed by extracting its archive.
//!
//! The harness and Node.js versions are set in `harness_version` and `node_version`; pnpm is the
//! latest at build time.

use std::env;
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use anyhow::Context;
use clap::Parser;
use platform_exec::exec;
use platform_nodejs as nodejs;
use platform_npm as npm;

const DSH_PACKAGE: &str = "@deepseek-ai/dsh";

const USAGE: &str = "usage: dsh portable <node|npm|pnpm> [args...]";

#[derive(Debug, clap::Parser)]
#[command(disable_help_flag = true, disable_version_flag = true)]
pub struct DshCommand {
  /// Arguments forwarded to dsh, or `portable <node|npm|pnpm> [args...]`
  #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
  args: Vec<OsString>,
}

fn main() -> anyhow::Result<()> {
  let args = DshCommand::parse();
  let exe = dunce::canonicalize(env::current_exe()?)?;
  let root = exe
    .parent()
    .and_then(Path::parent)
    .with_context(|| format!("no install folder for {}", exe.display()))?;
  let node_dir = root.join("lib").join("nodejs");

  // npm and pnpm are started through their JS entry scripts, which are the same on
  // every OS (no .cmd shims on Windows)
  let (entry, args) = match args.args.as_slice() {
    [portable, args @ ..] if portable == "portable" => {
      let (tool, args) = args.split_first().context(USAGE)?;
      match tool.to_str() {
        Some("node") => (None, args),
        Some("npm") => (Some(nodejs::npm_cli(&node_dir)), args),
        // pnpm's `bin` is a native binary on Linux and a JS shim elsewhere
        Some("pnpm") => {
          let pnpm = nodejs::modules_dir(&node_dir).join("pnpm");
          (Some(pnpm.join("bin").join("pnpm.mjs")), args)
        }
        _ => anyhow::bail!(USAGE),
      }
    }
    args => {
      let entry = npm::resolve_bin(&node_dir, DSH_PACKAGE).with_context(|| {
        format!(
          "the harness is missing: {} needs the lib folder it was released with in {}",
          exe.display(),
          root.display()
        )
      })?;
      (Some(entry), args)
    }
  };

  let node = nodejs::node_exe(&node_dir);
  let mut cmd = Command::new(&node);
  // dsh starts pnpm (for `dsh plugin`) from PATH, so the bundled tools always come first
  cmd
    .args(entry)
    .args(args)
    .env("PATH", nodejs::path_with_bin(&node_dir)?);

  match exec(&mut cmd).with_context(|| format!("run {}", node.display()))? {}
}
