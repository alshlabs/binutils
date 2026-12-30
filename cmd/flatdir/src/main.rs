//! `flatdir [DIR]` moves every file below a folder to its top level, slugifying the names,
//! then deletes the emptied folders. It lists the changes and asks before making them.
//!
//! Nothing is changed when two files would end up with the same name.
//!
//! `flatdir self-update [--check]` updates this binary itself.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use clap::Parser;
use platform_self_update::SelfUpdateCommand;
use walkdir::WalkDir;

#[derive(Debug, clap::Parser)]
#[command(args_conflicts_with_subcommands = true, disable_help_subcommand = true)]
pub struct FlatdirCommand {
  #[command(subcommand)]
  command: Option<FlatdirSubcommand>,

  /// The folder to flatten
  #[arg(default_value = ".")]
  scan_dir: PathBuf,

  /// Keep the original file names
  #[arg(long = "no-slugify")]
  no_slugify: bool,

  /// Make the changes without asking
  #[arg(short = 'y')]
  force: bool,
}

#[derive(Debug, clap::Subcommand)]
enum FlatdirSubcommand {
  /// Update this binary itself
  SelfUpdate(SelfUpdateCommand),
}

#[derive(Debug, Default)]
struct Plan {
  /// Source and destination of each file
  moves: Vec<(PathBuf, PathBuf)>,
  /// The top-level folders, which hold every other folder
  delete: Vec<PathBuf>,
}

fn main() -> anyhow::Result<()> {
  let args = FlatdirCommand::parse();
  if let Some(FlatdirSubcommand::SelfUpdate(args)) = &args.command {
    return platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), args);
  }

  let scan_dir = std::path::absolute(&args.scan_dir)
    .with_context(|| format!("resolve {}", args.scan_dir.display()))?;

  println!("Config:");
  println!("  Scanning: {}/**/*", scan_dir.display());
  println!("  Move to:  {}", scan_dir.display());
  println!("  Slugify:  {}", !args.no_slugify);
  println!();

  let plan = plan(&scan_dir, !args.no_slugify)?;
  if plan.moves.is_empty() && plan.delete.is_empty() {
    println!("Nothing to do");
    return Ok(());
  }

  for (from, to) in &plan.moves {
    println!("  From: {}", relative(from, &scan_dir).display());
    println!("  To:   {}\n", relative(to, &scan_dir).display());
  }
  println!("Delete Directories:");
  for dir in &plan.delete {
    println!("  {}", dir.display());
  }
  println!();

  if !args.force && !platform_prompt::confirm(&format!("Continue? ({} found)", plan.moves.len()))? {
    println!("Nothing changed");
    return Ok(());
  }

  apply(&plan)
}

fn relative<'a>(
  path: &'a Path,
  base: &Path,
) -> &'a Path {
  path.strip_prefix(base).unwrap_or(path)
}

fn plan(
  scan_dir: &Path,
  slugify: bool,
) -> anyhow::Result<Plan> {
  let mut plan = Plan::default();
  let mut taken = BTreeMap::<PathBuf, PathBuf>::new();

  for entry in WalkDir::new(scan_dir).min_depth(1).sort_by_file_name() {
    let entry = entry.with_context(|| format!("scan {}", scan_dir.display()))?;
    let path = entry.path();
    let top_level = entry.depth() == 1;

    let target = if path.is_file() {
      scan_dir.join(flat_name(path, slugify)?)
    } else if top_level {
      if path.is_dir() {
        plan.delete.push(path.to_path_buf());
      }
      path.to_path_buf()
    } else {
      continue;
    };

    if let Some(other) = taken.insert(target.clone(), path.to_path_buf()) {
      anyhow::bail!(
        "{} and {} would both become {}, nothing was changed",
        other.display(),
        path.display(),
        target.display()
      );
    }
    if target != path {
      plan.moves.push((path.to_path_buf(), target));
    }
  }

  Ok(plan)
}

fn apply(plan: &Plan) -> anyhow::Result<()> {
  for (from, to) in &plan.moves {
    println!("  Move: {}", to.display());
    fs::rename(from, to).with_context(|| format!("move {} to {}", from.display(), to.display()))?;
  }
  for dir in &plan.delete {
    println!("  Del:  {}", dir.display());
    fs::remove_dir_all(dir).with_context(|| format!("delete {}", dir.display()))?;
  }
  Ok(())
}

fn flat_name(
  path: &Path,
  slugify: bool,
) -> anyhow::Result<OsString> {
  let name = path
    .file_name()
    .with_context(|| format!("no file name in {}", path.display()))?;
  let stem = path.file_stem().unwrap_or(name);
  let slug = slug(&stem.to_string_lossy());
  if !slugify || slug.is_empty() {
    return Ok(name.to_owned());
  }

  let mut flat = OsString::from(slug);
  if let Some(extension) = path.extension() {
    flat.push(".");
    flat.push(extension);
  }
  Ok(flat)
}

fn slug(text: &str) -> String {
  deunicode::deunicode(text)
    .to_ascii_lowercase()
    .split(|c: char| !c.is_ascii_alphanumeric())
    .filter(|word| !word.is_empty())
    .collect::<Vec<_>>()
    .join("-")
}

#[cfg(test)]
mod tests {
  use super::*;

  fn write(
    dir: &Path,
    file: &str,
  ) -> anyhow::Result<()> {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().context("no parent")?)?;
    fs::write(path, file)?;
    Ok(())
  }

  #[test]
  fn slugs_are_lowercase_ascii_words() {
    assert_eq!(slug("Crème  Brûlée_(1)"), "creme-brulee-1");
    assert_eq!(slug("???"), "");
  }

  #[test]
  fn flattens_nested_files_and_removes_folders() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    write(dir.path(), "a/b/My File.TXT")?;
    write(dir.path(), "a/LICENSE")?;
    write(dir.path(), "keep.md")?;

    apply(&plan(dir.path(), true)?)?;

    let mut names = Vec::new();
    for entry in fs::read_dir(dir.path())? {
      names.push(entry?.file_name());
    }
    names.sort();
    assert_eq!(names, ["keep.md", "license", "my-file.TXT"]);
    Ok(())
  }

  #[test]
  fn refuses_name_collisions() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    write(dir.path(), "a/x.txt")?;
    write(dir.path(), "b/x.txt")?;
    assert!(plan(dir.path(), true).is_err());

    let dir = tempfile::tempdir()?;
    write(dir.path(), "a/x.txt")?;
    write(dir.path(), "x.txt")?;
    assert!(plan(dir.path(), false).is_err());
    Ok(())
  }
}
