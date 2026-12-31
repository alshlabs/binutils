use std::env;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use anyhow::Context;

/// The `lib` folder of the install this binary is in.
pub fn lib_dir() -> anyhow::Result<PathBuf> {
  let exe = dunce::canonicalize(env::current_exe()?)?;
  let root = exe
    .parent()
    .and_then(Path::parent)
    .with_context(|| format!("no install folder for {}", exe.display()))?;
  Ok(root.join("lib"))
}

/// Pi, with its own update check turned off.
pub fn pi_command(lib_dir: &Path) -> Command {
  let mut cmd = Command::new(
    lib_dir
      .join("pi")
      .join(format!("pi{}", env::consts::EXE_SUFFIX)),
  );
  cmd.env("PI_SKIP_VERSION_CHECK", "1");
  cmd
}
