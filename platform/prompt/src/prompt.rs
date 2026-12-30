use std::io::Write;

use anyhow::Context;

/// Asks `question` on stdout and reads the answer from stdin. Only `y` and `Y` are a yes.
pub fn confirm(question: &str) -> anyhow::Result<bool> {
  print!("{question} [y/N] ");
  std::io::stdout().flush().context("write the question")?;
  let mut line = String::new();
  std::io::stdin()
    .read_line(&mut line)
    .context("read the answer")?;
  Ok(matches!(line.trim(), "y" | "Y"))
}
