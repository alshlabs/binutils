//! Runs `bento`: `tui` opens the terminal interface, `web` is not implemented yet,
//! `self-update` updates this binary itself.
//! Other arguments are not forwarded anywhere yet.

mod cmd;

use std::ffi::OsString;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

use crate::cmd::TuiCommand;
use crate::cmd::WebCommand;
use crate::cmd::tui_main;
use crate::cmd::web_main;

#[derive(Debug, clap::Parser)]
#[command(disable_help_flag = true, disable_version_flag = true)]
pub struct BentoCommand {
  /// Arguments forwarded to bento
  #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
  args: Vec<OsString>,
}

#[derive(Debug, clap::Subcommand)]
pub enum BentoSubcommand {
  /// Open the terminal interface
  Tui(TuiCommand),

  /// Serve the web interface
  Web(WebCommand),

  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

#[derive(Debug, clap::Parser)]
#[command(name = "bento")]
struct ParsedBento {
  #[command(subcommand)]
  command: BentoSubcommand,
}

impl BentoCommand {
  /// The parsed subcommand, if the arguments start with one portobello handles
  /// itself (`tui`, `web` or `self-update`).
  pub fn subcommand(&self) -> anyhow::Result<Option<BentoSubcommand>> {
    match self.args.first().and_then(|arg| arg.to_str()) {
      Some("tui" | "web" | "self-update") => {}
      _ => return Ok(None),
    }
    let mut argv = vec![OsString::from("bento")];
    argv.extend(self.args.iter().cloned());
    ParsedBento::try_parse_from(argv)
      .map(|parsed| Some(parsed.command))
      .map_err(anyhow::Error::msg)
  }
}

fn main() -> anyhow::Result<()> {
  let args = BentoCommand::parse();
  match args.subcommand()? {
    Some(BentoSubcommand::Tui(tui)) => tui_main(&tui),
    Some(BentoSubcommand::Web(web)) => web_main(&web),
    Some(BentoSubcommand::SelfUpdate(args)) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
    None => anyhow::bail!("usage: bento tui [--theme minimal] [--harness \"COMMAND\"]"),
  }
}

#[cfg(test)]
mod tests {
  use clap::Parser;

  use super::BentoCommand;
  use super::BentoSubcommand;

  #[test]
  fn tui_parses_theme_and_harnesses() -> anyhow::Result<()> {
    let args = BentoCommand::try_parse_from([
      "bento",
      "tui",
      "--theme",
      "minimal",
      "--harness",
      "pi acp",
      "--harness",
      "opencode acp",
    ])?;
    let Some(BentoSubcommand::Tui(tui)) = args.subcommand()? else {
      anyhow::bail!("expected tui");
    };
    assert_eq!(tui.theme.as_deref(), Some("minimal"));
    assert_eq!(tui.harness, ["pi acp", "opencode acp"]);
    Ok(())
  }

  #[test]
  fn tui_defaults_and_web() -> anyhow::Result<()> {
    let args = BentoCommand::try_parse_from(["bento", "tui"])?;
    let Some(BentoSubcommand::Tui(tui)) = args.subcommand()? else {
      anyhow::bail!("expected tui");
    };
    assert_eq!(tui.theme, None);
    assert_eq!(tui.harness, [] as [String; 0]);

    let args = BentoCommand::try_parse_from(["bento", "web"])?;
    assert!(matches!(args.subcommand()?, Some(BentoSubcommand::Web(_))));
    Ok(())
  }

  #[test]
  fn tui_rejects_unknown_flags_and_other_commands_are_forwarded() -> anyhow::Result<()> {
    let args = BentoCommand::try_parse_from(["bento", "tui", "--nope"])?;
    assert!(args.subcommand().is_err());

    let args = BentoCommand::try_parse_from(["bento", "run", "--theme", "minimal"])?;
    assert!(args.subcommand()?.is_none());
    Ok(())
  }
}
