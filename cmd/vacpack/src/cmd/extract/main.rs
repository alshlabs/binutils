use std::fs;
use std::fs::File;
use std::io;
use std::io::IsTerminal;
use std::io::Read;
use std::io::Seek;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use flate2::read::GzDecoder;
use liblzma::read::XzDecoder;
use tar::EntryType;
use zip::ZipArchive;

use crate::format::Format;

#[derive(Debug, clap::Args)]
pub struct ExtractCommand {
  /// The archive to extract, or `-` for stdin
  pub target: Option<PathBuf>,
  /// Drop this many leading folders from each path
  #[arg(long = "strip-components", default_value_t = 0)]
  strip_components: usize,
  /// The folder to extract into
  #[arg(long = "output")]
  output: PathBuf,
  /// Only extract this file or folder, given as its path after --strip-components
  #[arg(long = "path")]
  path: Option<PathBuf>,
}

pub fn main(
  args: &ExtractCommand,
  format: Format,
) -> anyhow::Result<()> {
  match args.target.as_deref() {
    Some(path) if path != "-" => {
      let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
      match format {
        Format::TarGz => extract_tar(GzDecoder::new(file), args),
        Format::TarXz => extract_tar(XzDecoder::new(file), args),
        Format::Zip => extract_zip(file, args),
      }
      .with_context(|| format!("extract {}", path.display()))
    }
    target => {
      let mut stdin = io::stdin();
      if target.is_none() && stdin.is_terminal() {
        anyhow::bail!("No input file specified and stdin is not piped");
      }
      match format {
        Format::TarGz => extract_tar(GzDecoder::new(stdin), args),
        Format::TarXz => extract_tar(XzDecoder::new(stdin), args),
        Format::Zip => {
          // Reading a zip needs random access
          let mut buffer = Vec::new();
          stdin.read_to_end(&mut buffer).context("read stdin")?;
          extract_zip(io::Cursor::new(buffer), args)
        }
      }
      .context("extract stdin")
    }
  }
}

fn extract_tar(
  reader: impl Read,
  args: &ExtractCommand,
) -> anyhow::Result<()> {
  let output = create_output(args)?;
  let mut archive = tar::Archive::new(reader);
  for entry in archive.entries()? {
    let mut entry = entry?;
    let name = entry.path()?.into_owned();
    let Some(path) = entry_path(&name, args)? else {
      continue;
    };
    let target = output.join(path);
    let kind = entry.header().entry_type();
    prepare(&output, &target, kind == EntryType::Directory)?;

    if kind == EntryType::Link {
      let link = entry
        .link_name()?
        .with_context(|| format!("hard link without a target: {}", name.display()))?;
      let source = strip(&link, args.strip_components)?
        .with_context(|| format!("hard link to a stripped path: {}", name.display()))?;
      let source = output.join(source);
      check_inside(&output, &source)?;
      fs::hard_link(&source, &target)
    } else {
      entry.unpack(&target).map(|_| ())
    }
    .with_context(|| format!("extract {}", name.display()))?;
  }
  Ok(())
}

fn extract_zip(
  reader: impl Read + Seek,
  args: &ExtractCommand,
) -> anyhow::Result<()> {
  let output = create_output(args)?;
  let mut archive = ZipArchive::new(reader)?;
  for i in 0..archive.len() {
    let mut file = archive.by_index(i)?;
    let name = file
      .enclosed_name()
      .with_context(|| format!("archive entry {i} is outside the output folder"))?;
    let Some(path) = entry_path(&name, args)? else {
      continue;
    };
    let target = output.join(path);
    prepare(&output, &target, file.is_dir())?;

    if !file.is_dir() {
      let mut out =
        File::create(&target).with_context(|| format!("create {}", target.display()))?;
      io::copy(&mut file, &mut out).with_context(|| format!("extract {}", name.display()))?;
    }
    #[cfg(unix)]
    if let Some(mode) = file.unix_mode() {
      use std::os::unix::fs::PermissionsExt;
      fs::set_permissions(&target, fs::Permissions::from_mode(mode & 0o777))
        .with_context(|| format!("set the permissions of {}", target.display()))?;
    }
  }
  Ok(())
}

/// Creates the output folder and resolves it, so paths below it can be compared with it.
fn create_output(args: &ExtractCommand) -> anyhow::Result<PathBuf> {
  fs::create_dir_all(&args.output)
    .and_then(|()| args.output.canonicalize())
    .with_context(|| format!("create {}", args.output.display()))
}

/// Where an entry goes inside the output folder, or `None` when the options leave it out.
fn entry_path(
  name: &Path,
  args: &ExtractCommand,
) -> anyhow::Result<Option<PathBuf>> {
  let path = strip(name, args.strip_components)?;
  Ok(path.filter(|path| {
    args
      .path
      .as_ref()
      .is_none_or(|filter| path.starts_with(filter))
  }))
}

fn strip(
  name: &Path,
  count: usize,
) -> anyhow::Result<Option<PathBuf>> {
  let mut path = PathBuf::new();
  for (i, component) in name.components().enumerate() {
    match component {
      Component::Normal(part) if i >= count => path.push(part),
      Component::Normal(_) | Component::CurDir => {}
      Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
        anyhow::bail!(
          "archive entry outside the output folder: {}",
          name.display()
        )
      }
    }
  }
  Ok((!path.as_os_str().is_empty()).then_some(path))
}

/// Creates the folders `target` needs.
fn prepare(
  output: &Path,
  target: &Path,
  is_dir: bool,
) -> anyhow::Result<()> {
  let dir = if is_dir {
    target
  } else {
    target.parent().unwrap_or(output)
  };
  check_inside(output, dir)?;
  fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))
}

/// Fails when a symlink, such as one extracted earlier, leads `path` out of `output`.
fn check_inside(
  output: &Path,
  path: &Path,
) -> anyhow::Result<()> {
  for ancestor in path.ancestors().take_while(|path| *path != output) {
    match ancestor.symlink_metadata() {
      Ok(_) => {}
      Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
      Err(err) => return Err(err).with_context(|| format!("check {}", ancestor.display())),
    }
    let resolved = ancestor
      .canonicalize()
      .with_context(|| format!("resolve {}", ancestor.display()))?;
    if !resolved.starts_with(output) {
      anyhow::bail!("{} leads outside the output folder", ancestor.display());
    }
    return Ok(());
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use clap::Parser;

  use super::*;
  use crate::VacpackCommand;
  use crate::VacpackSubcommand;
  use crate::cmd::compress;

  fn extract_args(
    output: &Path,
    extra: &[&str],
  ) -> anyhow::Result<ExtractCommand> {
    let output = output.to_str().context("not UTF-8")?;
    let args = ["vacpack", "extract", "--output", output];
    match VacpackCommand::parse_from(args.iter().chain(extra)).command {
      VacpackSubcommand::Extract(args) => Ok(args),
      other => anyhow::bail!("{other:?}"),
    }
  }

  fn tar(
    build: impl Fn(&mut tar::Builder<Vec<u8>>) -> anyhow::Result<()>
  ) -> anyhow::Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder)?;
    Ok(builder.into_inner()?)
  }

  fn add(
    builder: &mut tar::Builder<Vec<u8>>,
    kind: EntryType,
    name: &str,
    link: &str,
  ) -> anyhow::Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.set_size(0);
    // set_path refuses `..`
    header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
    header.as_old_mut().linkname[..link.len()].copy_from_slice(link.as_bytes());
    header.set_cksum();
    builder.append(&header, io::empty())?;
    Ok(())
  }

  #[test]
  fn every_format_round_trips() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("source");
    fs::create_dir_all(source.join("a/b"))?;
    fs::write(source.join("a/b/file.txt"), "hello")?;
    fs::write(source.join("top.txt"), "top")?;

    for name in ["x.tar.gz", "x.tar.xz", "x.zip"] {
      let archive = source.join(name);
      let args = [
        "vacpack",
        "compress",
        source.to_str().context("not UTF-8")?,
        "--output",
        archive.to_str().context("not UTF-8")?,
      ];
      let VacpackSubcommand::Compress(args) = VacpackCommand::parse_from(args).command else {
        anyhow::bail!("not a compress command");
      };
      let format = Format::detect(&archive)?;
      compress::main(&args, format)?;

      let output = dir.path().join(name);
      let archive_arg = archive.to_str().context("not UTF-8")?;
      main(&extract_args(&output, &[archive_arg])?, format)?;
      assert_eq!(fs::read(output.join("a/b/file.txt"))?, b"hello");
      assert_eq!(fs::read(output.join("top.txt"))?, b"top");
      assert!(!output.join(name).exists());

      let output = dir.path().join(format!("{name}-part"));
      let extra = [archive_arg, "--strip-components", "1", "--path", "b"];
      main(&extract_args(&output, &extra)?, format)?;
      assert_eq!(fs::read(output.join("b/file.txt"))?, b"hello");
      assert!(!output.join("top.txt").exists());

      fs::remove_file(archive)?;
    }
    Ok(())
  }

  #[test]
  fn rejects_paths_outside_the_output() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let args = extract_args(&dir.path().join("out"), &[])?;
    for (kind, name, link) in [
      (EntryType::Regular, "../evil", ""),
      (EntryType::Regular, "/evil", ""),
      (EntryType::Link, "link", "../secret"),
    ] {
      let archive = tar(|builder| add(builder, kind, name, link))?;
      assert!(extract_tar(archive.as_slice(), &args).is_err(), "{name}");
    }
    assert!(!dir.path().join("evil").exists());
    Ok(())
  }

  #[cfg(unix)]
  #[test]
  fn rejects_writing_through_an_extracted_symlink() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let args = extract_args(&dir.path().join("out"), &[])?;
    let archive = tar(|builder| {
      add(builder, EntryType::Symlink, "link", "..")?;
      add(builder, EntryType::Regular, "link/sub/evil", "")
    })?;
    assert!(extract_tar(archive.as_slice(), &args).is_err());
    assert!(!dir.path().join("sub").exists());
    Ok(())
  }

  #[test]
  fn hard_links_follow_the_stripped_path() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let output = dir.path().join("out");
    let args = extract_args(&output, &["--strip-components", "1"])?;
    let archive = tar(|builder| {
      add(builder, EntryType::Regular, "pkg/a", "")?;
      add(builder, EntryType::Link, "pkg/b", "pkg/a")
    })?;
    extract_tar(archive.as_slice(), &args)?;
    assert!(output.join("b").exists());
    Ok(())
  }
}
