use include_dir::Dir;
use include_dir::File;
use include_dir::include_dir;

/// The libraries of `vendor/web` that the page uses.
static VENDORED: [(&str, Dir<'static>); 1] = [(
  "preact@11.3.0",
  include_dir!("$CARGO_MANIFEST_DIR/../../vendor/web/preact@11.3.0"),
)];

pub async fn vendor_files_get(
  req: uhttp::Request,
  res: uhttp::Response,
  (): (),
) -> uhttp::HandlerResult {
  let Some(file) = vendored_file(req.uri.path()) else {
    return res.status(uhttp::StatusCode::NOT_FOUND).empty();
  };
  // Licences have no extension, and no hash.
  if file.path().extension().is_none() {
    return res
      .header(uhttp::headers::CONTENT_TYPE, "text/plain; charset=utf-8")
      .body(file.contents());
  }
  res
    .header(
      uhttp::headers::CONTENT_TYPE,
      "text/javascript; charset=utf-8",
    )
    // The names change with the content.
    .header(uhttp::headers::CACHE_CONTROL, "max-age=31536000, immutable")
    .body(file.contents())
}

fn vendored_file(path: &str) -> Option<&'static File<'static>> {
  let (library, name) = path.strip_prefix("/vendor/")?.split_once('/')?;
  let (_, files) = VENDORED.iter().find(|(name, _)| *name == library)?;
  files.get_file(name)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
  use std::path::Path;

  use sha2::Digest;
  use sha2::Sha256;

  use super::vendored_file;

  // Browsers never ask again for a vendored file they have, so its name must change with its
  // content.
  #[test]
  fn vendored_names_have_content_hash() {
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/web");
    for library in std::fs::read_dir(vendor).unwrap() {
      for file in std::fs::read_dir(library.unwrap().path()).unwrap() {
        let path = file.unwrap().path();
        let Some(stem) = path.extension().and(path.file_stem()) else {
          continue; // licences
        };
        let hash = stem.to_str().unwrap().rsplit_once('-').unwrap().1;
        let digest = Sha256::digest(std::fs::read(&path).unwrap());
        let prefix = u32::from_be_bytes(digest[..4].try_into().unwrap());
        assert_eq!(hash, format!("{prefix:08x}"), "{}", path.display());
      }
    }
  }

  #[test]
  fn serves_the_libraries_of_the_import_map() {
    let html = include_str!("../web/index.html");
    let paths: Vec<&str> = html
      .split('"')
      .filter(|text| text.starts_with("/vendor/"))
      .collect();
    assert_ne!(paths, [] as [&str; 0]);
    for path in paths {
      assert!(vendored_file(path).is_some(), "{path}");
    }
    assert!(vendored_file("/vendor/preact@11.3.0/../../../Cargo.toml").is_none());
  }
}
