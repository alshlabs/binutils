use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
  TarGz,
  TarXz,
  Zip,
}

impl Format {
  pub fn detect(path: &Path) -> anyhow::Result<Self> {
    match path.extension().and_then(|extension| extension.to_str()) {
      Some("gz") => Ok(Self::TarGz),
      Some("xz") => Ok(Self::TarXz),
      Some("zip") => Ok(Self::Zip),
      _ => anyhow::bail!("Unable to detect the format of {}", path.display()),
    }
  }
}
