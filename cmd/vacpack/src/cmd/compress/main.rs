use std::fs::File;
use std::io;
use std::io::Write;
use std::num::NonZero;
use std::path::Path;
use std::path::PathBuf;

use anyhow::Context;
use gzp::ZWriter;
use gzp::deflate::Gzip;
use gzp::par::compress::Compression;
use gzp::par::compress::ParCompressBuilder;
use liblzma::stream::MtStreamBuilder;
use liblzma::write::XzEncoder;
use walkdir::DirEntry;
use walkdir::WalkDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

use crate::format::Format;

#[derive(Debug, clap::Args)]
pub struct CompressCommand {
  /// The folder to compress
  target: PathBuf,
  /// The folder that a relative target is in
  #[arg(long = "cwd", default_value = ".")]
  cwd: PathBuf,
  /// The archive to write
  #[arg(long = "output")]
  pub output: PathBuf,
}

pub fn main(
  args: &CompressCommand,
  format: Format,
) -> anyhow::Result<()> {
  let source = args.cwd.join(&args.target);
  let source =
    std::path::absolute(&source).with_context(|| format!("resolve {}", source.display()))?;
  let output = std::path::absolute(&args.output)
    .with_context(|| format!("resolve {}", args.output.display()))?;
  if !source.is_dir() {
    anyhow::bail!("{} is not a folder", source.display());
  }

  let file = File::create(&output).with_context(|| format!("create {}", output.display()))?;
  match format {
    Format::TarGz => compress_tar_gz(&source, &output, file),
    Format::TarXz => compress_tar_xz(&source, &output, file),
    Format::Zip => compress_zip(&source, &output, file),
  }
  .with_context(|| format!("write {}", output.display()))
}

fn threads() -> usize {
  std::thread::available_parallelism().map_or(1, NonZero::get)
}

/// Everything in `source` with its path in the archive, except the archive being written.
fn entries(
  source: &Path,
  output: &Path,
) -> anyhow::Result<Vec<(DirEntry, PathBuf)>> {
  let mut entries = Vec::new();
  for entry in WalkDir::new(source).min_depth(1) {
    let entry = entry.with_context(|| format!("read {}", source.display()))?;
    if entry.path() != output {
      let name = entry.path().strip_prefix(source)?.to_path_buf();
      entries.push((entry, name));
    }
  }
  Ok(entries)
}

fn compress_tar_gz(
  source: &Path,
  output: &Path,
  file: File,
) -> anyhow::Result<()> {
  let mut encoder = ParCompressBuilder::<Gzip>::new()
    .num_threads(threads())?
    .compression_level(Compression::best())
    .from_writer(file);
  write_tar(source, output, &mut encoder)?;
  encoder.finish()?;
  Ok(())
}

fn compress_tar_xz(
  source: &Path,
  output: &Path,
  file: File,
) -> anyhow::Result<()> {
  let stream = MtStreamBuilder::new()
    .threads(u32::try_from(threads())?)
    .preset(9)
    .encoder()?;
  let mut encoder = XzEncoder::new_stream(file, stream);
  write_tar(source, output, &mut encoder)?;
  encoder.finish()?;
  Ok(())
}

fn write_tar(
  source: &Path,
  output: &Path,
  writer: impl Write,
) -> anyhow::Result<()> {
  let mut tar = tar::Builder::new(writer);
  tar.follow_symlinks(false);
  for (entry, name) in entries(source, output)? {
    let path = entry.path();
    let kind = entry.file_type();
    if kind.is_dir() {
      tar.append_dir(&name, path)
    } else if kind.is_file() || kind.is_symlink() {
      tar.append_path_with_name(path, &name)
    } else {
      eprintln!("Skipped {}, not a file or folder", path.display());
      continue;
    }
    .with_context(|| format!("add {}", path.display()))?;
  }
  tar.finish()?;
  Ok(())
}

fn compress_zip(
  source: &Path,
  output: &Path,
  file: File,
) -> anyhow::Result<()> {
  let options = SimpleFileOptions::default()
    .compression_method(zip::CompressionMethod::Deflated)
    .unix_permissions(0o755);
  let mut zip = ZipWriter::new(file);
  for (entry, name) in entries(source, output)? {
    let path = entry.path();
    // Zip paths always use `/`
    let mut parts = Vec::new();
    for part in &name {
      parts.push(
        part
          .to_str()
          .with_context(|| format!("{} is not valid UTF-8", path.display()))?,
      );
    }
    let name = parts.join("/");

    // Symlinks are followed, a zip holds what they point to
    let metadata = std::fs::metadata(path).with_context(|| format!("read {}", path.display()))?;
    if metadata.is_dir() {
      zip.add_directory(name, options)?;
    } else if metadata.is_file() {
      let mut input = File::open(path).with_context(|| format!("open {}", path.display()))?;
      zip.start_file(
        name,
        options.large_file(metadata.len() >= u64::from(u32::MAX)),
      )?;
      io::copy(&mut input, &mut zip).with_context(|| format!("add {}", path.display()))?;
    } else {
      eprintln!("Skipped {}, not a file or folder", path.display());
    }
  }
  zip.finish()?;
  Ok(())
}
