//! `rrm -f <name> [DIR]` searches a folder for files and folders with the given names, lists
//! them, and deletes them after asking.
//!
//! `rrm self-update [--check]` updates this binary itself.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use clap::CommandFactory;
use clap::Parser;
use platform_self_update::SelfUpdateCommand;
use walkdir::WalkDir;

#[derive(Debug, clap::Parser)]
#[command(args_conflicts_with_subcommands = true, disable_help_subcommand = true)]
pub struct RrmCommand {
  #[command(subcommand)]
  command: Option<RrmSubcommand>,

  /// The directory to search within
  #[arg(default_value = ".")]
  target_dir: PathBuf,
  /// A file name or folder name to look for
  #[arg(short = 'f', long = "find")]
  find_names: Vec<OsString>,
  /// A file name to look for
  #[arg(short = 'F', long = "file")]
  file_names: Vec<OsString>,
  /// A directory name to look for
  #[arg(short = 'D', long = "dir")]
  dir_names: Vec<OsString>,
  /// Exclude files and directories with name matching
  #[arg(short = 'e', long = "exclude")]
  exclude_names: Vec<OsString>,
  /// Delete without asking
  #[arg(long = "force")]
  force: bool,
}

#[derive(Debug, clap::Subcommand)]
enum RrmSubcommand {
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

fn main() -> anyhow::Result<()> {
  let args = RrmCommand::parse();
  if let Some(RrmSubcommand::SelfUpdate(args)) = &args.command {
    return platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), args);
  }
  if args.find_names.is_empty() && args.dir_names.is_empty() && args.file_names.is_empty() {
    return RrmCommand::command().print_help().context("print the help");
  }

  let target_dir = std::path::absolute(&args.target_dir)
    .with_context(|| format!("resolve {}", args.target_dir.display()))?;

  println!("Looking within:");
  println!("  {}", target_dir.display());

  println!();
  println!("Looking for:");
  for name in &args.dir_names {
    println!("  [DIR] {}", name.display());
  }
  for name in &args.file_names {
    println!("  [FILE] {}", name.display());
  }
  for name in &args.find_names {
    println!("  {}", name.display());
  }
  if !args.exclude_names.is_empty() {
    println!("Excluding");
    for name in &args.exclude_names {
      println!("  {}", name.display());
    }
  }

  println!();
  println!("Found:");
  let matches = find(&args, &target_dir);
  println!();

  if !args.force
    && !platform_prompt::confirm(&format!("Delete matches? ({} found)", matches.len()))?
  {
    println!("Nothing deleted");
    return Ok(());
  }

  for path in &matches {
    println!("  {}", path.display());
    if path.is_dir() {
      fs::remove_dir_all(path)
    } else {
      fs::remove_file(path)
    }
    .with_context(|| format!("delete {}", path.display()))?;
  }
  Ok(())
}

/// Prints and returns the matches. Folders that can't be read are reported and skipped, and
/// matched folders aren't searched.
fn find(
  args: &RrmCommand,
  target_dir: &Path,
) -> Vec<PathBuf> {
  let mut matches = Vec::new();
  let mut walk = WalkDir::new(target_dir).into_iter();

  while let Some(entry) = walk.next() {
    let entry = match entry {
      Ok(entry) => entry,
      Err(err) => {
        eprintln!("  Skipped: {:#}", anyhow::Error::from(err));
        continue;
      }
    };
    let path = entry.path();
    let name = entry.file_name();
    let named = |names: &[OsString]| names.iter().any(|wanted| wanted == name);
    let is_dir = path.is_dir();

    if named(&args.exclude_names) {
      if entry.file_type().is_dir() {
        walk.skip_current_dir();
      }
      continue;
    }

    let wanted = named(&args.find_names)
      || (is_dir && named(&args.dir_names))
      || (path.is_file() && named(&args.file_names));
    if wanted && (is_dir || path.is_file()) {
      println!("  {}", path.display());
      matches.push(path.to_path_buf());
      if entry.file_type().is_dir() {
        walk.skip_current_dir();
      }
    }
  }

  matches
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn finds_by_kind_and_skips_excluded_and_matched_folders() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    for folder in ["a/node_modules/node_modules", "skip/node_modules", "b/log"] {
      fs::create_dir_all(root.join(folder))?;
    }
    fs::write(root.join("a/log"), "")?;

    let found = |args: &[&str]| {
      let args = RrmCommand::parse_from(["rrm"].iter().chain(args));
      let mut matches = find(&args, root);
      matches.sort();
      matches
    };

    assert_eq!(
      found(&["-f", "node_modules", "-e", "skip"]),
      [root.join("a/node_modules")]
    );
    assert_eq!(found(&["-F", "log"]), [root.join("a/log")]);
    assert_eq!(found(&["-D", "log"]), [root.join("b/log")]);
    assert_eq!(
      found(&["-f", "log"]),
      [root.join("a/log"), root.join("b/log")]
    );
    Ok(())
  }
}
