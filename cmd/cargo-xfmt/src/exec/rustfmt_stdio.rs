use std::io::Read;
use std::io::Write;

use anyhow::Context;

use super::rustfmt::run_rustfmt;
use crate::CargoXfmtCommand;

pub fn rustfmt_stdio(args: &CargoXfmtCommand) -> anyhow::Result<i32> {
  let cwd = std::env::current_dir().context("find the current folder")?;
  let mut input = Vec::new();
  std::io::stdin()
    .read_to_end(&mut input)
    .context("read the source from stdin")?;

  let (code, stdout) = run_rustfmt(&cwd, args, &input)?;
  std::io::stdout()
    .write_all(&stdout)
    .context("print the formatted source")?;
  Ok(code)
}
