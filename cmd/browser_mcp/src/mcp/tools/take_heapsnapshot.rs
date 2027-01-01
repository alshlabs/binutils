use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use chromiumoxide::Page;
use chromiumoxide::cdp::js_protocol::heap_profiler::DisableParams;
use chromiumoxide::cdp::js_protocol::heap_profiler::EventAddHeapSnapshotChunk;
use chromiumoxide::cdp::js_protocol::heap_profiler::TakeHeapSnapshotParams;
use chromiumoxide::error::CdpError;
use futures_util::FutureExt as _;
use futures_util::Stream;
use futures_util::StreamExt as _;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;

use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::ToolOutput;

const HEAP_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TakeHeapsnapshotRequest {
  #[schemars(description = "Targets a specific page by ID.")]
  pub page_id: f64,
  #[schemars(description = "A path to a .heapsnapshot file to save the heapsnapshot to.")]
  pub file_path: String,
}

pub async fn take_heapsnapshot(
  tool_context: ToolContext,
  Parameters(TakeHeapsnapshotRequest { page_id, file_path }): Parameters<TakeHeapsnapshotRequest>,
) -> anyhow::Result<ToolOutput> {
  let page = tool_context.require_page(page_id).await?;

  let path = with_heapsnapshot_extension(&file_path);
  let snapshot = capture(&page).await?;

  save(&path, snapshot.as_bytes()).await?;

  Ok(ToolOutput::text(format!(
    "Heap snapshot saved to {}",
    path.to_string_lossy()
  )))
}

async fn capture(page: &Page) -> anyhow::Result<String> {
  // takeHeapSnapshot reports completion only by resolving; the chunks arrive as
  // events while it is in flight, so the listener has to exist before the call.
  let chunks = page.event_listener::<EventAddHeapSnapshotChunk>().await?;

  let command = page.execute(TakeHeapSnapshotParams::default());
  let flush = page.execute(DisableParams::default());
  let snapshot = tokio::time::timeout(
    HEAP_SNAPSHOT_TIMEOUT,
    collect_snapshot(command, flush, chunks),
  )
  .await
  .map_err(|_| anyhow::anyhow!("Timed out capturing the heap snapshot."))??;

  Ok(String::from_utf8(snapshot)?)
}

// chromiumoxide hands a command's response to its caller before the events that
// arrived with it are delivered, so the chunks are only all queued once the reply
// to HeapProfiler.disable has arrived.
async fn collect_snapshot<T, U, Command, Flush, Chunks>(
  command: Command,
  flush: Flush,
  mut chunks: Chunks,
) -> Result<Vec<u8>, CdpError>
where
  Command: Future<Output = Result<T, CdpError>>,
  Flush: Future<Output = Result<U, CdpError>>,
  Chunks: Stream<Item = Arc<EventAddHeapSnapshotChunk>> + Unpin,
{
  command.await?;
  flush.await?;

  let mut snapshot = Vec::new();
  while let Some(Some(event)) = chunks.next().now_or_never() {
    snapshot.extend_from_slice(event.chunk.as_bytes());
  }

  Ok(snapshot)
}

fn with_heapsnapshot_extension(file_path: &str) -> PathBuf {
  let path = Path::new(file_path);
  let mut filename = path.file_name().map_or_default(PathBuf::from);
  filename.set_extension("heapsnapshot");

  match path.parent() {
    Some(parent) => parent.join(filename),
    None => filename,
  }
}

async fn save(
  path: &Path,
  contents: &[u8],
) -> anyhow::Result<()> {
  if let Some(parent) = path.parent()
    && !parent.as_os_str().is_empty()
  {
    tokio::fs::create_dir_all(parent)
      .await
      .with_context(|| format!("could not create folder {}", parent.display()))?;
  }

  tokio::fs::write(path, contents)
    .await
    .with_context(|| format!("could not write {}", path.display()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use std::future::ready;
  use std::sync::Arc;

  use chromiumoxide::cdp::js_protocol::heap_profiler::EventAddHeapSnapshotChunk;
  use chromiumoxide::error::CdpError;
  use futures_util::stream;

  use super::collect_snapshot;

  fn chunk(text: &str) -> Arc<EventAddHeapSnapshotChunk> {
    Arc::new(EventAddHeapSnapshotChunk {
      chunk: text.to_owned(),
    })
  }

  #[tokio::test]
  async fn chunks_queued_when_the_command_resolves_are_kept() {
    let chunks = stream::iter([chunk("{\"snap"), chunk("shot\":{}}")]);

    let snapshot = collect_snapshot(
      ready(Ok::<(), CdpError>(())),
      ready(Ok::<(), CdpError>(())),
      chunks,
    )
    .await
    .unwrap();

    assert_eq!(snapshot, b"{\"snapshot\":{}}".to_vec());
  }

  #[tokio::test]
  async fn chunks_sent_while_the_flush_runs_are_kept() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tx.send(chunk("{}")).unwrap();
    let chunks = stream::poll_fn(move |cx| rx.poll_recv(cx));
    let flush = async move {
      tx.send(chunk("!")).unwrap();
      Ok::<(), CdpError>(())
    };

    let snapshot = collect_snapshot(ready(Ok::<(), CdpError>(())), flush, chunks)
      .await
      .unwrap();

    assert_eq!(snapshot, b"{}!".to_vec());
  }
}
