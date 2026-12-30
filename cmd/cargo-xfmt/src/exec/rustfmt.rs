use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::process::Stdio;

use anyhow::Context;

use crate::CargoXfmtCommand;
use crate::platform::RustfmtToml;
use crate::platform::read_edition;

/// Formats every file in `args.files`, returning the last failing exit code.
pub fn rustfmt(args: &CargoXfmtCommand) -> anyhow::Result<i32> {
  let mut code = 0;
  for file in &args.files {
    let file_code = rustfmt_one(file, args)?;
    if file_code != 0 {
      code = file_code;
    }
  }
  Ok(code)
}

fn rustfmt_one(
  file: &Path,
  args: &CargoXfmtCommand,
) -> anyhow::Result<i32> {
  let input = fs::read(file).with_context(|| format!("read {}", file.display()))?;
  let (code, stdout) = run_rustfmt(file, args, &input)?;
  if args.check {
    std::io::stdout()
      .write_all(&stdout)
      .context("print the diff")?;
  } else if code == 0 {
    fs::write(file, stdout).with_context(|| format!("write {}", file.display()))?;
  }
  Ok(code)
}

/// Runs rustfmt on `input` with the config and edition that apply to `path`, returning its exit
/// code and output: the formatted source, or a diff with `--check`.
pub fn run_rustfmt(
  path: &Path,
  args: &CargoXfmtCommand,
  input: &[u8],
) -> anyhow::Result<(i32, Vec<u8>)> {
  let edition = read_edition(path)?;
  let config = RustfmtToml::find(path)?;

  let mut cmd = Command::new("rustfmt");
  if args.check {
    cmd.arg("--check");
  }
  if let Some(edition) = edition {
    cmd.arg("--edition").arg(edition);
  }
  cmd
    .args(config.args())
    .args(&args.additional_args)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped());

  let _hidden = (!args.preserve_config).then(|| config.hide()).transpose()?;
  let mut child = cmd.spawn().context("run rustfmt")?;
  // Taken so that it is closed after writing, which rustfmt waits for
  child
    .stdin
    .take()
    .context("Unable to get stdin for rustfmt")?
    .write_all(input)
    .context("send the source to rustfmt")?;
  let output = child.wait_with_output().context("wait for rustfmt")?;

  let code = output.status.code().unwrap_or(1);
  // With --check, rustfmt exits with 0 for unformatted stdin
  if args.check && code == 0 && !output.stdout.is_empty() {
    return Ok((1, output.stdout));
  }
  Ok((code, output.stdout))
}

#[cfg(test)]
mod tests {
  use clap::Parser;

  use super::*;

  #[test]
  fn formats_every_file_and_check_leaves_them_alone() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = |name: &str| dir.path().join(name);
    fs::write(path("Cargo.toml"), "[package]\nedition = \"2024\"\n")?;
    fs::write(path("rustfmt.toml"), "tab_spaces = 2\n")?;
    for name in ["a.rs", "b.rs"] {
      fs::write(path(name), "fn main() {\n    run();\n}\n")?;
    }
    let run = |extra: &[&str]| {
      let mut args = CargoXfmtCommand::parse_from(["cargo-xfmt"].iter().chain(extra));
      args.files = vec![path("a.rs"), path("b.rs")];
      rustfmt(&args)
    };
    let formatted = "fn main() {\n  run();\n}\n";

    assert_eq!(run(&["--check"])?, 1);
    assert_eq!(run(&[])?, 0);
    assert_eq!(run(&["--check"])?, 0);
    assert_eq!(run(&["--preserve-config"])?, 0);

    for name in ["a.rs", "b.rs"] {
      assert_eq!(fs::read_to_string(path(name))?, formatted);
    }
    Ok(())
  }
}
