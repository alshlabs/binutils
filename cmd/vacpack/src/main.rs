//! `vacpack` compresses folders into `.tar.gz`, `.tar.xz` and `.zip` archives and extracts them,
//! with the same arguments on every platform.
//!
//! `compress` and `extract` pick the format from the archive's extension, and the
//! `compress-*` and `extract-*` commands set it. Extracting rejects archives with entries
//! that would land outside the output folder.
//!
//! `vacpack self-update [--check]` updates this binary itself.

mod cmd;
mod format;

use clap::Parser;
use platform_self_update::SelfUpdateCommand;

use crate::cmd::compress;
use crate::cmd::compress::CompressCommand;
use crate::cmd::extract;
use crate::cmd::extract::ExtractCommand;
use crate::format::Format;

#[derive(Debug, clap::Parser)]
#[command(version)]
pub struct VacpackCommand {
  #[command(subcommand)]
  command: VacpackSubcommand,
}

#[derive(Debug, clap::Subcommand)]
enum VacpackSubcommand {
  /// Compress a folder, in the format given by the output's extension
  Compress(CompressCommand),
  /// Compress a folder into a .tar.gz
  CompressTarGz(CompressCommand),
  /// Compress a folder into a .tar.xz
  CompressTarXz(CompressCommand),
  /// Compress a folder into a .zip
  CompressZip(CompressCommand),
  /// Extract an archive, in the format given by its extension
  Extract(ExtractCommand),
  /// Extract a .tar.gz
  ExtractTarGz(ExtractCommand),
  /// Extract a .tar.xz
  ExtractTarXz(ExtractCommand),
  /// Extract a .zip
  ExtractZip(ExtractCommand),
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  match VacpackCommand::parse().command {
    VacpackSubcommand::Compress(args) => compress::main(&args, Format::detect(&args.output)?),
    VacpackSubcommand::CompressTarGz(args) => compress::main(&args, Format::TarGz),
    VacpackSubcommand::CompressTarXz(args) => compress::main(&args, Format::TarXz),
    VacpackSubcommand::CompressZip(args) => compress::main(&args, Format::Zip),
    VacpackSubcommand::Extract(args) => {
      let Some(target) = &args.target else {
        anyhow::bail!("The format of stdin is unknown, use an extract-* command");
      };
      extract::main(&args, Format::detect(target)?)
    }
    VacpackSubcommand::ExtractTarGz(args) => extract::main(&args, Format::TarGz),
    VacpackSubcommand::ExtractTarXz(args) => extract::main(&args, Format::TarXz),
    VacpackSubcommand::ExtractZip(args) => extract::main(&args, Format::Zip),
    VacpackSubcommand::SelfUpdate(args) => {
      platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)
    }
  }
}
