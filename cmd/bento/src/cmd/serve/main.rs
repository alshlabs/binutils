use anyhow::Context;
use uhttp::file_server::FileServer;
use uhttp::file_server::TranspileOptions;

use super::handlers;

const ADDRESS: &str = "127.0.0.1:8080";

pub fn main() -> anyhow::Result<()> {
  tokio::runtime::Runtime::new()
    .context("start the async runtime")?
    .block_on(serve())
}

async fn serve() -> anyhow::Result<()> {
  let mut app = uhttp::Router::new(());
  app.get("/api/healthy/live", handlers::api_healthy_live_get);
  app.get("/vendor/*", handlers::vendor_files_get);
  app.get("/*", uhttp::without_context(file_server()?));

  println!("Serving on http://{ADDRESS}");
  uhttp::Server::builder()
    .handler(app.handler())
    .listen(ADDRESS)
    .await
    .with_context(|| format!("listen on {ADDRESS}"))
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
