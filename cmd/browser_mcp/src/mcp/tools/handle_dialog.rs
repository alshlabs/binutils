use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::page::DialogType;
use chromiumoxide::cdp::browser_protocol::page::HandleJavaScriptDialogParams;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::schemars;
use tokio::sync::oneshot;
use tokio::sync::watch::Receiver;
use tokio::task::JoinHandle;

use crate::mcp::tool_context::DialogState;
use crate::mcp::tool_context::PageDialog;
use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::common::DialogAction;
use crate::mcp::tools::common::ToolOutput;

#[derive(Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct HandleDialogRequest {
  #[schemars(description = "Targets a specific page by ID.")]
  pub page_id: f64,
  #[schemars(description = "Whether to dismiss or accept the dialog")]
  pub action: DialogAction,
  #[schemars(description = "Optional prompt text to enter into the dialog.")]
  pub prompt_text: Option<String>,
}

// How to answer a dialog that opens while another tool call is in flight.
pub(crate) enum DialogResponse {
  Accept,
  Dismiss,
  Prompt(String),
}

impl DialogResponse {
  // A value that is neither verb is the text to answer a window.prompt with.
  pub(crate) fn parse(action: &str) -> Self {
    match action {
      "accept" => DialogResponse::Accept,
      "dismiss" => DialogResponse::Dismiss,
      text => DialogResponse::Prompt(text.to_owned()),
    }
  }

  fn params(&self) -> HandleJavaScriptDialogParams {
    match self {
      DialogResponse::Accept => HandleJavaScriptDialogParams::new(true),
      DialogResponse::Dismiss => HandleJavaScriptDialogParams::new(false),
      DialogResponse::Prompt(text) => {
        let mut params = HandleJavaScriptDialogParams::new(true);
        params.prompt_text = Some(text.clone());
        params
      }
    }
  }
}

// Answers dialogs for as long as a call is in flight. A page that blocks on a
// dialog otherwise stalls that call until the dialog is answered, which nothing
// else can do while the call is still running.
pub(crate) struct DialogWatcher {
  handled: Arc<AtomicBool>,
  stop: Option<oneshot::Sender<()>>,
  task: Option<JoinHandle<()>>,
}

impl DialogWatcher {
  pub(crate) fn start(
    page: Page,
    dialog: Arc<PageDialog>,
    response: DialogResponse,
    before_unload_only: bool,
  ) -> Self {
    let handled = Arc::new(AtomicBool::new(false));
    let (stop, stop_rx) = oneshot::channel();
    let opened = dialog.subscribe();

    let task = tokio::spawn(watch(
      page,
      dialog,
      opened,
      response,
      before_unload_only,
      Arc::clone(&handled),
      stop_rx,
    ));

    Self {
      handled,
      stop: Some(stop),
      task: Some(task),
    }
  }

  // Stops watching and reports whether a dialog was answered.
  pub(crate) async fn finish(mut self) -> bool {
    if let Some(stop) = self.stop.take() {
      let _ = stop.send(());
    }
    if let Some(task) = self.task.take() {
      let _ = task.await;
    }

    self.handled.load(Ordering::SeqCst)
  }
}

impl Drop for DialogWatcher {
  fn drop(&mut self) {
    if let Some(stop) = self.stop.take() {
      let _ = stop.send(());
    }
  }
}

async fn watch(
  page: Page,
  dialog: Arc<PageDialog>,
  mut opened: Receiver<DialogState>,
  response: DialogResponse,
  before_unload_only: bool,
  handled: Arc<AtomicBool>,
  mut stop: oneshot::Receiver<()>,
) {
  loop {
    tokio::select! {
      _ = &mut stop => return,
      changed = opened.changed() => {
        if changed.is_err() {
          return;
        }
        let _ = opened.borrow_and_update();
        while let Some((current, opened_before)) = dialog.open_with_count() {
          if before_unload_only && current.dialog_type != DialogType::Beforeunload.as_ref() {
            break;
          }

          if page.execute(response.params()).await.is_ok() {
            handled.store(true, Ordering::SeqCst);
          }
          dialog.mark_answered(opened_before);
        }
      }
    }
  }
}

pub async fn handle_dialog(
  tool_context: ToolContext,
  Parameters(HandleDialogRequest {
    page_id,
    action,
    prompt_text,
  }): Parameters<HandleDialogRequest>,
) -> anyhow::Result<ToolOutput> {
  let page = tool_context.require_page(page_id).await?;
  let dialog = tool_context
    .page_dialog(page_id)
    .await
    .ok_or_else(|| anyhow::anyhow!("No open dialog found"))?;
  let Some((_, opened_before)) = dialog.open_with_count() else {
    anyhow::bail!("No open dialog found");
  };

  let (accept, message) = match action {
    DialogAction::Accept => (true, "Successfully accepted the dialog"),
    DialogAction::Dismiss => (false, "Successfully dismissed the dialog"),
  };

  let mut params = HandleJavaScriptDialogParams::new(accept);
  params.prompt_text = prompt_text;
  // The dialog may already have been dismissed outside of MCP, so a failed CDP
  // call still means it is no longer blocking; erroring would be a false alarm.
  if let Err(error) = page.execute(params).await {
    eprintln!("browser-mcp: could not answer a dialog: {error}");
  }
  dialog.mark_answered(opened_before);

  Ok(ToolOutput::text(message))
}
