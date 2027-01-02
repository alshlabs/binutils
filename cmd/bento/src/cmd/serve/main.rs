use std::path::Path;

use anyhow::Context;
use uhttp::file_server::FileServer;
use uhttp::file_server::TranspileOptions;

const ADDRESS: &str = "127.0.0.1:8080";

pub fn main() -> anyhow::Result<()> {
  tokio::runtime::Runtime::new()
    .context("start the async runtime")?
    .block_on(serve())
}

async fn serve() -> anyhow::Result<()> {
  println!("Serving on http://{ADDRESS}");
  uhttp::Server::builder()
    .handler(web_files()?)
    .listen(ADDRESS)
    .await
    .with_context(|| format!("listen on {ADDRESS}"))
}

/// The files of `web/`. Browsers keep vendored ones for good: their names change with their
/// content.
fn web_files() -> anyhow::Result<uhttp::HandleFunc> {
  let files = file_server()?;
  Ok(Box::new(move |req, res| {
    let path = req.uri.path();
    // Licences have no extension, and no hash.
    let hashed = path.starts_with("/vendor/") && Path::new(path).extension().is_some();
    let response = files(req, res);
    Box::pin(async move {
      let mut response = response.await?;
      // Unknown paths get index.html.
      let found = !response
        .headers()
        .get(uhttp::headers::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
      if hashed && found {
        response
          .headers_mut()
          .insert("cache-control", "max-age=31536000, immutable".parse()?);
      }
      Ok(response)
    })
  }))
}

#[cfg(not(debug_assertions))]
fn file_server() -> anyhow::Result<uhttp::HandleFunc> {
  use std::sync::Arc;

  use uhttp::file_server::AsyncIncludeDirFileSystem;
  use uhttp::file_server::ETagStrategy;
  use uhttp::file_server::SourceMapMode;

  static WEB_DIR: include_dir::Dir<'static> =
    include_dir::include_dir!("$CARGO_MANIFEST_DIR/src/cmd/serve/web");

  FileServer::builder()
    .file_system(AsyncIncludeDirFileSystem::new(WEB_DIR.clone()))
    .root_dir("")
    // Embedded files have no modification time.
    .etag(ETagStrategy::Hash)
    .compress(true)
    .implicit_extensions(true)
    .fallback_route("index.html")
    .fallback_status(uhttp::StatusCode::OK)
    .cache(Arc::default())
    .transpile(
      TranspileOptions::builder()
        .source_maps(SourceMapMode::Linked)
        .minify(true)
        .build(),
    )
    .build()
}

#[cfg(debug_assertions)]
fn file_server() -> anyhow::Result<uhttp::HandleFunc> {
  FileServer::builder()
    .root_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src/cmd/serve/web"))
    .implicit_extensions(true)
    .fallback_route("index.html")
    .fallback_status(uhttp::StatusCode::OK)
    .transpile(TranspileOptions::builder().build())
    .build()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
  use std::path::Path;

  use sha2::Digest;
  use sha2::Sha256;

  // Browsers never ask again for a vendored file they have, so its name must change with its
  // content.
  #[test]
  fn vendored_names_have_content_hash() {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/cmd/serve/web");
    for library in std::fs::read_dir(web.join("vendor")).unwrap() {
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

    // An unknown path gets index.html, so a wrong name isn't an obvious error.
    let html = std::fs::read_to_string(web.join("index.html")).unwrap();
    for (start, _) in html.match_indices("vendor/") {
      let file = html[start..].split('"').next().unwrap();
      assert!(web.join(file).is_file(), "{file}");
    }
  }
}
