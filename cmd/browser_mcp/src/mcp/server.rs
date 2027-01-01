use std::sync::Arc;

use rmcp::ErrorData;
use rmcp::RoleServer;
use rmcp::ServerHandler;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CacheScope;
use rmcp::model::CallToolRequestParams;
use rmcp::model::CallToolResponse;
use rmcp::model::CallToolResult;
use rmcp::model::ContentBlock;
use rmcp::model::ListToolsResult;
use rmcp::model::PaginatedRequestParams;
use rmcp::model::ProtocolVersion;
use rmcp::model::ResultType;
use rmcp::model::ServerCapabilities;
use rmcp::model::ServerConfig;
use rmcp::service::RequestContext;
use rmcp::tool;
use rmcp::tool_handler;
use rmcp::tool_router;
use tokio::sync::Mutex;
use tokio::sync::OwnedMutexGuard;
use tokio::sync::OwnedRwLockReadGuard;
use tokio::sync::OwnedRwLockWriteGuard;
use tokio::sync::RwLock;

use crate::mcp::schema;
use crate::mcp::tool_context::ConsoleMessage;
use crate::mcp::tool_context::OpenDialog;
use crate::mcp::tool_context::ToolContext;
use crate::mcp::tools::click::ClickRequest;
use crate::mcp::tools::click::click;
use crate::mcp::tools::close_page::ClosePageRequest;
use crate::mcp::tools::close_page::close_page;
use crate::mcp::tools::common::ResponseParts;
use crate::mcp::tools::common::ToolOutput;
use crate::mcp::tools::common::assemble_response;
use crate::mcp::tools::common::error_text;
use crate::mcp::tools::drag::DragRequest;
use crate::mcp::tools::drag::drag;
use crate::mcp::tools::emulate::EmulateRequest;
use crate::mcp::tools::emulate::emulate;
use crate::mcp::tools::evaluate_script::EvaluateScriptRequest;
use crate::mcp::tools::evaluate_script::evaluate_script;
use crate::mcp::tools::fill::FillRequest;
use crate::mcp::tools::fill::fill;
use crate::mcp::tools::fill_form::FillFormRequest;
use crate::mcp::tools::fill_form::fill_form;
use crate::mcp::tools::get_console_message::GetConsoleMessageRequest;
use crate::mcp::tools::get_console_message::get_console_message;
use crate::mcp::tools::get_css_styles::GetCssStylesRequest;
use crate::mcp::tools::get_css_styles::get_css_styles;
use crate::mcp::tools::get_network_request::GetNetworkRequestRequest;
use crate::mcp::tools::get_network_request::get_network_request;
use crate::mcp::tools::handle_dialog::HandleDialogRequest;
use crate::mcp::tools::handle_dialog::handle_dialog;
use crate::mcp::tools::hover::HoverRequest;
use crate::mcp::tools::hover::hover;
use crate::mcp::tools::list_console_messages::ListConsoleMessagesRequest;
use crate::mcp::tools::list_console_messages::format_message;
use crate::mcp::tools::list_console_messages::group_consecutive;
use crate::mcp::tools::list_console_messages::list_console_messages;
use crate::mcp::tools::list_network_requests::ListNetworkRequestsRequest;
use crate::mcp::tools::list_network_requests::list_network_requests;
use crate::mcp::tools::list_pages::ListPagesRequest;
use crate::mcp::tools::list_pages::list_pages;
use crate::mcp::tools::list_pages::page_list;
use crate::mcp::tools::navigate_page::NavigatePageRequest;
use crate::mcp::tools::navigate_page::navigate_page;
use crate::mcp::tools::new_page::NewPageRequest;
use crate::mcp::tools::new_page::new_page;
use crate::mcp::tools::performance_analyze_insight::PerformanceAnalyzeInsightRequest;
use crate::mcp::tools::performance_analyze_insight::performance_analyze_insight;
use crate::mcp::tools::performance_start_trace::PerformanceStartTraceRequest;
use crate::mcp::tools::performance_start_trace::performance_start_trace;
use crate::mcp::tools::performance_stop_trace::PerformanceStopTraceRequest;
use crate::mcp::tools::performance_stop_trace::performance_stop_trace;
use crate::mcp::tools::press_key::PressKeyRequest;
use crate::mcp::tools::press_key::press_key;
use crate::mcp::tools::resize_page::ResizePageRequest;
use crate::mcp::tools::resize_page::resize_page;
use crate::mcp::tools::select_page::SelectPageRequest;
use crate::mcp::tools::select_page::select_page;
use crate::mcp::tools::take_heapsnapshot::TakeHeapsnapshotRequest;
use crate::mcp::tools::take_heapsnapshot::take_heapsnapshot;
use crate::mcp::tools::take_screenshot::TakeScreenshotRequest;
use crate::mcp::tools::take_screenshot::take_screenshot;
use crate::mcp::tools::take_snapshot::TakeSnapshotRequest;
use crate::mcp::tools::take_snapshot::snapshot_text;
use crate::mcp::tools::take_snapshot::take_snapshot;
use crate::mcp::tools::type_text::TypeTextRequest;
use crate::mcp::tools::type_text::type_text;
use crate::mcp::tools::upload_file::UploadFileRequest;
use crate::mcp::tools::upload_file::upload_file;
use crate::mcp::tools::wait_for::WaitForRequest;
use crate::mcp::tools::wait_for::wait_for;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockKind {
  Exclusive,
  Page,
  None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ToolSettings {
  read_only: bool,
  lock: LockKind,
  blocked_by_dialog: bool,
  console_errors: bool,
}

fn settings(name: &str) -> Option<ToolSettings> {
  let (read_only, lock) = match name {
    "handle_dialog" => (false, LockKind::None),
    "list_pages" | "performance_analyze_insight" | "select_page" => (true, LockKind::Exclusive),
    "close_page"
    | "emulate"
    | "evaluate_script"
    | "new_page"
    | "performance_start_trace"
    | "performance_stop_trace"
    | "resize_page"
    | "take_heapsnapshot" => (false, LockKind::Exclusive),
    "get_console_message"
    | "get_css_styles"
    | "list_console_messages"
    | "list_network_requests"
    | "wait_for" => (true, LockKind::Page),
    "click"
    | "drag"
    | "fill"
    | "fill_form"
    | "get_network_request"
    | "hover"
    | "navigate_page"
    | "press_key"
    | "take_screenshot"
    | "take_snapshot"
    | "type_text"
    | "upload_file" => (false, LockKind::Page),
    _ => return None,
  };

  let blocked_by_dialog = matches!(
    name,
    "click"
      | "drag"
      | "emulate"
      | "evaluate_script"
      | "fill"
      | "fill_form"
      | "get_css_styles"
      | "get_network_request"
      | "hover"
      | "performance_start_trace"
      | "performance_stop_trace"
      | "press_key"
      | "take_heapsnapshot"
      | "take_screenshot"
      | "take_snapshot"
      | "type_text"
      | "upload_file"
      | "wait_for"
  );

  let console_errors = !matches!(
    name,
    "handle_dialog"
      | "list_pages"
      | "new_page"
      | "select_page"
      | "close_page"
      | "evaluate_script"
      | "list_console_messages"
      | "get_console_message"
  );

  Some(ToolSettings {
    read_only,
    lock,
    blocked_by_dialog,
    console_errors,
  })
}

enum ToolLock {
  Exclusive {
    _guard: OwnedRwLockWriteGuard<()>,
  },
  Page {
    _read: OwnedRwLockReadGuard<()>,
    _page: Option<OwnedMutexGuard<()>>,
  },
  None,
}

async fn acquire_lock(
  lock: Arc<RwLock<()>>,
  settings: ToolSettings,
  page_mutex: Option<Arc<Mutex<()>>>,
) -> ToolLock {
  match settings.lock {
    LockKind::Exclusive => ToolLock::Exclusive {
      _guard: lock.write_owned().await,
    },
    LockKind::Page => {
      let read = lock.read_owned().await;
      let page = match page_mutex {
        Some(mutex) => Some(mutex.lock_owned().await),
        None => None,
      };
      ToolLock::Page {
        _read: read,
        _page: page,
      }
    }
    LockKind::None => ToolLock::None,
  }
}

#[derive(Debug)]
enum RunError {
  Cancelled,
  Join(tokio::task::JoinError),
}

async fn run_locked<T, F, Fut>(
  lock: Arc<RwLock<()>>,
  settings: ToolSettings,
  page_mutex: Option<Arc<Mutex<()>>>,
  cancel: impl Future<Output = ()>,
  run: F,
) -> Result<T, RunError>
where
  T: Send + 'static,
  F: FnOnce() -> Fut + Send + 'static,
  Fut: Future<Output = T> + Send + 'static,
{
  tokio::pin!(cancel);
  let lock = tokio::select! {
    lock = acquire_lock(lock, settings, page_mutex) => lock,
    () = &mut cancel => return Err(RunError::Cancelled),
  };

  let mut handle = tokio::spawn(async move {
    let _lock = lock;
    run().await
  });

  tokio::select! {
    result = &mut handle => result.map_err(RunError::Join),
    () = &mut cancel => Err(RunError::Cancelled),
  }
}

#[derive(Debug, Clone, Copy, Default)]
struct ToolCall {
  page_id: Option<f64>,
  console_baseline: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct BrowserServer {
  tool_router: ToolRouter<Self>,
  tool_context: ToolContext,
  call: ToolCall,
}

const MAX_CONSOLE_ERRORS: usize = 10;

fn console_errors_from(
  messages: Vec<ConsoleMessage>,
  baseline: u64,
) -> Option<String> {
  let messages: Vec<_> = messages
    .into_iter()
    .filter(|message| message.id > baseline && message.message_type == "error")
    .collect();
  if messages.is_empty() {
    return None;
  }

  let grouped = group_consecutive(messages);
  let shown = &grouped[..grouped.len().min(MAX_CONSOLE_ERRORS)];
  let mut lines = vec!["## Console errors during this call".to_owned()];
  for message in shown {
    lines.push(format_message(message, false));
  }
  if grouped.len() > shown.len() {
    lines.push(format!(
      "{} more not shown. Call list_console_messages to list them.",
      grouped.len() - shown.len()
    ));
  }
  Some(lines.join("\n"))
}

fn argument_error(
  name: &str,
  result: CallToolResult,
) -> CallToolResult {
  if result.is_error != Some(true) || result.content.len() != 1 {
    return result;
  }
  let Some(ContentBlock::Text(text)) = result.content.first() else {
    return result;
  };
  let Some(details) = text.text.strip_prefix("failed to deserialize parameters: ") else {
    return result;
  };
  CallToolResult::error(vec![ContentBlock::text(format!(
    "Input validation error: Invalid arguments for tool {name}: {details}"
  ))])
}

impl BrowserServer {
  pub fn new(tool_context: ToolContext) -> Self {
    Self {
      tool_router: Self::tool_router(),
      tool_context,
      call: ToolCall::default(),
    }
  }

  async fn finish(
    &self,
    result: anyhow::Result<ToolOutput>,
  ) -> CallToolResult {
    self.tool_context.fence_events().await;
    let dialog = match self.call.page_id {
      Some(page_id) => self.tool_context.open_dialog(page_id).await,
      None => None,
    };

    let mut parts = ResponseParts {
      dialog: dialog.as_ref().map(OpenDialog::block_text),
      ..ResponseParts::default()
    };

    match result {
      Ok(output) => {
        parts.content = output.content;
        if output.include_pages {
          parts.pages = Some(
            page_list(&self.tool_context)
              .await
              .map_err(|error| error_text(&error)),
          );
        }
        if output.include_snapshot
          && dialog.is_none()
          && let Some(page_id) = self.call.page_id
        {
          parts.snapshot = Some(match self.tool_context.require_page(page_id).await {
            Ok(page) => snapshot_text(&self.tool_context, page_id, &page)
              .await
              .map(|text| format!("## Latest page snapshot\n{text}"))
              .map_err(|error| format!("## Latest page snapshot failed: {}", error_text(&error))),
            Err(error) => Err(format!(
              "## Latest page snapshot failed: {}",
              error_text(&error)
            )),
          });
        }
      }
      Err(error) => {
        parts.is_error = true;
        parts.content = vec![ContentBlock::text(error_text(&error))];
      }
    }

    if let (Some(page_id), Some(baseline)) = (self.call.page_id, self.call.console_baseline) {
      let messages = self.tool_context.console_messages(page_id, true).await;
      parts.console_errors = console_errors_from(messages, baseline);
    }
    parts.restart_notice = self
      .tool_context
      .take_restart_notice()
      .await
      .map(str::to_owned);

    assemble_response(parts)
  }
}

#[tool_router]
impl BrowserServer {
  #[tool(description = "Clicks on the provided element")]
  async fn click(
    &self,
    Parameters(request): Parameters<ClickRequest>,
  ) -> CallToolResult {
    let result = click(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Closes the page by its index. The last open page cannot be closed.")]
  async fn close_page(
    &self,
    Parameters(request): Parameters<ClosePageRequest>,
  ) -> CallToolResult {
    let result = close_page(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Drag an element onto another element")]
  async fn drag(
    &self,
    Parameters(request): Parameters<DragRequest>,
  ) -> CallToolResult {
    let result = drag(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Emulates various features on the target page.")]
  async fn emulate(
    &self,
    Parameters(request): Parameters<EmulateRequest>,
  ) -> CallToolResult {
    let result = emulate(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Evaluate a JavaScript function inside the target page. Returns the response as JSON, so returned values have to be JSON-serializable."
  )]
  async fn evaluate_script(
    &self,
    Parameters(request): Parameters<EvaluateScriptRequest>,
  ) -> CallToolResult {
    let result = evaluate_script(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Type text into an input, text area or select an option from a <select> element."
  )]
  async fn fill(
    &self,
    Parameters(request): Parameters<FillRequest>,
  ) -> CallToolResult {
    let result = fill(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Fill out multiple form elements (inputs, selects, checkboxes, radios) at once. ALWAYS prefer this tool over multiple individual 'fill' or 'click' calls when interacting with forms. It is significantly faster, more reliable, and reduces turn count. Example: Fill username, password, and check \"Remember Me\" in one call."
  )]
  async fn fill_form(
    &self,
    Parameters(request): Parameters<FillFormRequest>,
  ) -> CallToolResult {
    let result = fill_form(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Gets a console message by its ID. You can get all messages by calling list_console_messages."
  )]
  async fn get_console_message(
    &self,
    Parameters(request): Parameters<GetConsoleMessageRequest>,
  ) -> CallToolResult {
    let result = get_console_message(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Retrieve matched CSS rules, inline styles, inherited styles, and cascade information for an element identified by its UID.\nUse this tool to debug why specific CSS properties are applied, overridden, or conflicting. Results are paginated and return 10 rules per page by default; use pageIdx to page through the remaining rules. Requires a UID from take_snapshot."
  )]
  async fn get_css_styles(
    &self,
    Parameters(request): Parameters<GetCssStylesRequest>,
  ) -> CallToolResult {
    let result = get_css_styles(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Gets a network request by an optional reqid, if omitted returns the currently selected request in the DevTools Network panel. Useful for inspecting request headers (including 'Cookie') and response headers (including 'Set-Cookie' and directives)."
  )]
  async fn get_network_request(
    &self,
    Parameters(request): Parameters<GetNetworkRequestRequest>,
  ) -> CallToolResult {
    let result = get_network_request(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "If a browser dialog was opened, use this command to handle it")]
  async fn handle_dialog(
    &self,
    Parameters(request): Parameters<HandleDialogRequest>,
  ) -> CallToolResult {
    let result = handle_dialog(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Hover over the provided element")]
  async fn hover(
    &self,
    Parameters(request): Parameters<HoverRequest>,
  ) -> CallToolResult {
    let result = hover(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "List all console messages for the target page since the last navigation.")]
  async fn list_console_messages(
    &self,
    Parameters(request): Parameters<ListConsoleMessagesRequest>,
  ) -> CallToolResult {
    let result = list_console_messages(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Lists the most recent requests for the target page since the last navigation."
  )]
  async fn list_network_requests(
    &self,
    Parameters(request): Parameters<ListNetworkRequestsRequest>,
  ) -> CallToolResult {
    let result = list_network_requests(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Get a list of pages open in the browser.")]
  async fn list_pages(
    &self,
    Parameters(request): Parameters<ListPagesRequest>,
  ) -> CallToolResult {
    let result = list_pages(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Go to a URL, or back, forward, or reload. Use project URL if not specified otherwise."
  )]
  async fn navigate_page(
    &self,
    Parameters(request): Parameters<NavigatePageRequest>,
  ) -> CallToolResult {
    let result = navigate_page(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Open a new tab and load a URL. Use project URL if not specified otherwise."
  )]
  async fn new_page(
    &self,
    Parameters(request): Parameters<NewPageRequest>,
  ) -> CallToolResult {
    let result = new_page(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Provides more detailed information on a specific Performance Insight of an insight set that was highlighted in the results of a trace recording."
  )]
  async fn performance_analyze_insight(
    &self,
    Parameters(request): Parameters<PerformanceAnalyzeInsightRequest>,
  ) -> CallToolResult {
    let result = performance_analyze_insight(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Start a performance trace on the target webpage. Use to find frontend performance issues, Core Web Vitals (LCP, INP, CLS), and improve page load speed."
  )]
  async fn performance_start_trace(
    &self,
    Parameters(request): Parameters<PerformanceStartTraceRequest>,
  ) -> CallToolResult {
    let result = performance_start_trace(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Stop the active performance trace recording on the target webpage.")]
  async fn performance_stop_trace(
    &self,
    Parameters(request): Parameters<PerformanceStopTraceRequest>,
  ) -> CallToolResult {
    let result = performance_stop_trace(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Press a key or key combination. Use this when other input methods like fill() cannot be used (e.g., keyboard shortcuts, navigation keys, or special key combinations)."
  )]
  async fn press_key(
    &self,
    Parameters(request): Parameters<PressKeyRequest>,
  ) -> CallToolResult {
    let result = press_key(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Resizes the page's window so that the page has specified dimension")]
  async fn resize_page(
    &self,
    Parameters(request): Parameters<ResizePageRequest>,
  ) -> CallToolResult {
    let result = resize_page(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Select a page. The selection is marked in list_pages, and bringToFront brings the page's tab to the front."
  )]
  async fn select_page(
    &self,
    Parameters(request): Parameters<SelectPageRequest>,
  ) -> CallToolResult {
    let result = select_page(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Capture a heap snapshot of the target page. Use to analyze the memory distribution of JavaScript objects and debug memory leaks."
  )]
  async fn take_heapsnapshot(
    &self,
    Parameters(request): Parameters<TakeHeapsnapshotRequest>,
  ) -> CallToolResult {
    let result = take_heapsnapshot(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Take a screenshot of the page or element.")]
  async fn take_screenshot(
    &self,
    Parameters(request): Parameters<TakeScreenshotRequest>,
  ) -> CallToolResult {
    let result = take_screenshot(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(
    description = "Take a text snapshot of the target page based on the a11y tree. The snapshot lists page elements along with a unique\nidentifier (uid). Always use the latest snapshot. Prefer taking a snapshot over taking a screenshot. The snapshot indicates the element selected\nin the DevTools Elements panel (if any)."
  )]
  async fn take_snapshot(
    &self,
    Parameters(request): Parameters<TakeSnapshotRequest>,
  ) -> CallToolResult {
    let result = take_snapshot(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Type text using keyboard into a previously focused input")]
  async fn type_text(
    &self,
    Parameters(request): Parameters<TypeTextRequest>,
  ) -> CallToolResult {
    let result = type_text(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Upload a file through a provided element.")]
  async fn upload_file(
    &self,
    Parameters(request): Parameters<UploadFileRequest>,
  ) -> CallToolResult {
    let result = upload_file(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }

  #[tool(description = "Wait for the specified text to appear on the selected page.")]
  async fn wait_for(
    &self,
    Parameters(request): Parameters<WaitForRequest>,
  ) -> CallToolResult {
    let result = wait_for(self.tool_context.clone(), Parameters(request)).await;
    self.finish(result).await
  }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for BrowserServer {
  fn get_info(&self) -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
      .with_instructions("Controls a browser over the Chrome DevTools Protocol")
  }

  // The trait makes this async
  #[allow(clippy::unused_async_trait_impl)]
  async fn call_tool(
    &self,
    request: CallToolRequestParams,
    context: RequestContext<RoleServer>,
  ) -> Result<CallToolResponse, ErrorData> {
    let Some(tool_settings) = settings(&request.name) else {
      return Err(ErrorData::invalid_params("tool not found".to_owned(), None));
    };

    let page_id = request
      .arguments
      .as_ref()
      .and_then(|arguments| arguments.get("pageId"))
      .and_then(serde_json::Value::as_f64);
    let page_mutex = match (tool_settings.lock, page_id) {
      (LockKind::Page, Some(page_id)) => self.tool_context.page_mutex(page_id).await,
      _ => None,
    };

    let mut server = self.clone();
    server.call.page_id = page_id;

    if tool_settings.blocked_by_dialog
      && let Some(page_id) = page_id
      && let Some(dialog) = self.tool_context.open_dialog(page_id).await
    {
      return Ok(
        server
          .finish(Err(anyhow::anyhow!(dialog.blocked_message())))
          .await
          .into(),
      );
    }

    let cancel = context.ct.clone().cancelled_owned();
    let name = request.name.to_string();
    let tool_context = self.tool_context.clone();
    let result = run_locked(
      self.tool_context.lock(),
      tool_settings,
      page_mutex,
      cancel,
      move || async move {
        if tool_settings.blocked_by_dialog
          && let Some(page_id) = page_id
          && let Some(dialog) = tool_context.open_dialog(page_id).await
        {
          return Ok(
            server
              .finish(Err(anyhow::anyhow!(dialog.blocked_message())))
              .await,
          );
        }

        server.call.console_baseline = if tool_settings.console_errors
          && let Some(page_id) = page_id
        {
          Some(
            tool_context
              .latest_console_message_id(page_id)
              .await
              .unwrap_or(0),
          )
        } else {
          None
        };

        let inner = ToolCallContext::new(&server, request, context);
        let CallToolResponse::Complete(result) = server.tool_router.call(inner).await? else {
          return Err(ErrorData::internal_error(
            "unexpected tool response".to_owned(),
            None,
          ));
        };
        Ok(argument_error(&name, result))
      },
    )
    .await;

    match result {
      Ok(Ok(result)) => Ok(result.into()),
      Ok(Err(error)) => Err(error),
      Err(RunError::Cancelled) => Err(ErrorData::internal_error("Request cancelled", None)),
      Err(RunError::Join(error)) => {
        let error = anyhow::Error::new(error).context("Tool execution failed");
        Ok(CallToolResult::error(vec![ContentBlock::text(error_text(&error))]).into())
      }
    }
  }

  // The trait makes this async
  #[allow(clippy::unused_async_trait_impl)]
  async fn list_tools(
    &self,
    _request: Option<PaginatedRequestParams>,
    context: RequestContext<RoleServer>,
  ) -> Result<ListToolsResult, ErrorData> {
    let supports_cache_hints = context
      .protocol_version()
      .is_some_and(|version| version >= ProtocolVersion::V_2026_07_28);

    let tools = self
      .tool_router
      .list_all()
      .into_iter()
      .map(|mut tool| {
        let mut schema = (*tool.input_schema).clone();
        schema::normalize(&tool.name, &mut schema);
        tool.input_schema = std::sync::Arc::new(schema);
        let read_only = settings(&tool.name).is_some_and(|settings| settings.read_only);
        schema::annotate(&mut tool, read_only);
        tool
      })
      .collect();

    Ok(ListToolsResult {
      result_type: Some(ResultType::COMPLETE),
      tools,
      meta: None,
      next_cursor: None,
      ttl_ms: supports_cache_hints.then_some(0),
      cache_scope: supports_cache_hints.then_some(CacheScope::Public),
    })
  }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use std::sync::Arc;
  use std::sync::atomic::AtomicUsize;
  use std::sync::atomic::Ordering;
  use std::time::Duration;

  use rmcp::ServiceExt;
  use serde_json::json;
  use tokio::io::AsyncBufReadExt;
  use tokio::io::AsyncWriteExt;
  use tokio::io::BufReader;
  use tokio::sync::Mutex;
  use tokio::sync::Notify;
  use tokio::sync::RwLock;

  use super::BrowserServer;
  use super::LockKind;
  use super::RunError;
  use super::console_errors_from;
  use super::run_locked;
  use super::settings;
  use crate::browser::BrowserManager;
  use crate::browser::BrowserOptions;
  use crate::mcp::tool_context::ToolContext;
  use crate::mcp::tools::common::error_text;

  fn server() -> BrowserServer {
    BrowserServer::new(ToolContext::new(BrowserManager::new(
      BrowserOptions::default(),
    )))
  }

  #[test]
  fn settings_cover_exactly_the_registered_tools() {
    let registered = server()
      .tool_router
      .list_all()
      .into_iter()
      .map(|tool| tool.name.to_string())
      .collect::<Vec<_>>();

    for name in &registered {
      assert!(settings(name).is_some(), "{name} is missing from settings");
    }

    for name in [
      "close_page",
      "emulate",
      "evaluate_script",
      "list_pages",
      "new_page",
      "performance_analyze_insight",
      "performance_start_trace",
      "performance_stop_trace",
      "resize_page",
      "select_page",
      "take_heapsnapshot",
    ] {
      assert_eq!(settings(name).unwrap().lock, LockKind::Exclusive, "{name}");
    }
    assert_eq!(settings("handle_dialog").unwrap().lock, LockKind::None);
    assert_eq!(settings("click").unwrap().lock, LockKind::Page);
    assert!(settings("lighthouse_audit").is_none());
    assert!(settings("missing_tool").is_none());

    for name in [
      "get_console_message",
      "get_css_styles",
      "list_console_messages",
      "list_network_requests",
      "list_pages",
      "performance_analyze_insight",
      "select_page",
      "wait_for",
    ] {
      assert!(settings(name).unwrap().read_only, "{name}");
    }
    assert!(!settings("click").unwrap().read_only);

    for name in [
      "click",
      "drag",
      "emulate",
      "evaluate_script",
      "fill",
      "fill_form",
      "get_css_styles",
      "get_network_request",
      "hover",
      "performance_start_trace",
      "performance_stop_trace",
      "press_key",
      "take_heapsnapshot",
      "take_screenshot",
      "take_snapshot",
      "type_text",
      "upload_file",
      "wait_for",
    ] {
      assert!(settings(name).unwrap().blocked_by_dialog, "{name}");
    }
    for name in [
      "list_pages",
      "list_console_messages",
      "get_console_message",
      "navigate_page",
    ] {
      assert!(!settings(name).unwrap().blocked_by_dialog, "{name}");
    }
    for name in [
      "list_pages",
      "new_page",
      "select_page",
      "close_page",
      "evaluate_script",
      "handle_dialog",
      "list_console_messages",
      "get_console_message",
    ] {
      assert!(!settings(name).unwrap().console_errors, "{name}");
    }
    assert!(settings("click").unwrap().console_errors);
    assert!(settings("take_snapshot").unwrap().console_errors);
    assert!(settings("navigate_page").unwrap().console_errors);
  }

  #[tokio::test]
  async fn two_page_calls_run_in_order_and_different_pages_run_together() {
    let lock = Arc::new(RwLock::new(()));
    let page_one = Arc::new(Mutex::new(()));
    let page_two = Arc::new(Mutex::new(()));

    let first_started = Arc::new(Notify::new());
    let release_first = Arc::new(Notify::new());
    let order = Arc::new(tokio::sync::Mutex::new(Vec::new()));

    let first = {
      let lock = Arc::clone(&lock);
      let page = Arc::clone(&page_one);
      let settings = settings("click").unwrap();
      let first_started = Arc::clone(&first_started);
      let release_first = Arc::clone(&release_first);
      let order = Arc::clone(&order);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          Some(page),
          std::future::pending(),
          move || async move {
            order.lock().await.push("first-start");
            first_started.notify_one();
            release_first.notified().await;
            order.lock().await.push("first-end");
          },
        )
        .await
        .unwrap();
      })
    };

    first_started.notified().await;

    let second = {
      let lock = Arc::clone(&lock);
      let page = Arc::clone(&page_one);
      let settings = settings("click").unwrap();
      let order = Arc::clone(&order);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          Some(page),
          std::future::pending(),
          move || async move {
            order.lock().await.push("second");
          },
        )
        .await
        .unwrap();
      })
    };
    tokio::task::yield_now().await;
    assert_eq!(*order.lock().await, vec!["first-start"]);

    let other = {
      let lock = Arc::clone(&lock);
      let page = Arc::clone(&page_two);
      let settings = settings("click").unwrap();
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          Some(page),
          std::future::pending(),
          move || async move { "other" },
        )
        .await
        .unwrap()
      })
    };
    assert_eq!(
      tokio::time::timeout(Duration::from_secs(1), other)
        .await
        .unwrap()
        .unwrap(),
      "other"
    );

    release_first.notify_one();
    first.await.unwrap();
    second.await.unwrap();
    assert_eq!(
      *order.lock().await,
      vec!["first-start", "first-end", "second"]
    );
  }

  #[tokio::test]
  async fn exclusive_call_runs_alone_and_unlocked_call_runs_beside_it() {
    let lock = Arc::new(RwLock::new(()));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let counter = Arc::new(AtomicUsize::new(0));

    let exclusive = {
      let lock = Arc::clone(&lock);
      let settings = settings("list_pages").unwrap();
      let started = Arc::clone(&started);
      let release = Arc::clone(&release);
      let counter = Arc::clone(&counter);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          None,
          std::future::pending(),
          move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
            started.notify_one();
            release.notified().await;
            counter.fetch_add(1, Ordering::SeqCst);
          },
        )
        .await
        .unwrap();
      })
    };
    started.notified().await;

    let waiting = {
      let lock = Arc::clone(&lock);
      let settings = settings("click").unwrap();
      let page = Arc::new(Mutex::new(()));
      let counter = Arc::clone(&counter);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          Some(page),
          std::future::pending(),
          move || async move {
            counter.fetch_add(1, Ordering::SeqCst);
          },
        )
        .await
        .unwrap();
      })
    };
    tokio::task::yield_now().await;
    assert_eq!(counter.load(Ordering::SeqCst), 1);

    let unlocked = {
      let lock = Arc::clone(&lock);
      let settings = settings("handle_dialog").unwrap();
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          None,
          std::future::pending(),
          move || async move { "dialog" },
        )
        .await
        .unwrap()
      })
    };
    assert_eq!(
      tokio::time::timeout(Duration::from_secs(1), unlocked)
        .await
        .unwrap()
        .unwrap(),
      "dialog"
    );

    release.notify_one();
    exclusive.await.unwrap();
    waiting.await.unwrap();
    assert_eq!(counter.load(Ordering::SeqCst), 3);
  }

  #[tokio::test]
  async fn exclusive_call_waits_for_a_running_page_call() {
    let lock = Arc::new(RwLock::new(()));
    let page = Arc::new(Mutex::new(()));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let order = Arc::new(tokio::sync::Mutex::new(Vec::new()));

    let page_call = {
      let lock = Arc::clone(&lock);
      let page = Arc::clone(&page);
      let settings = settings("click").unwrap();
      let started = Arc::clone(&started);
      let release = Arc::clone(&release);
      let order = Arc::clone(&order);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          Some(page),
          std::future::pending(),
          move || async move {
            order.lock().await.push("page-start");
            started.notify_one();
            release.notified().await;
            order.lock().await.push("page-end");
          },
        )
        .await
        .unwrap();
      })
    };
    started.notified().await;

    let exclusive = {
      let lock = Arc::clone(&lock);
      let settings = settings("list_pages").unwrap();
      let order = Arc::clone(&order);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          None,
          std::future::pending(),
          move || async move {
            order.lock().await.push("exclusive");
          },
        )
        .await
        .unwrap();
      })
    };
    tokio::task::yield_now().await;
    assert_eq!(*order.lock().await, vec!["page-start"]);

    release.notify_one();
    page_call.await.unwrap();
    exclusive.await.unwrap();
    assert_eq!(
      *order.lock().await,
      vec!["page-start", "page-end", "exclusive"]
    );
  }

  #[tokio::test]
  async fn cancelled_waiting_call_never_runs() {
    let lock = Arc::new(RwLock::new(()));
    let settings = settings("list_pages").unwrap();
    let held = Arc::clone(&lock).write_owned().await;
    let cancel = Arc::new(Notify::new());
    let ran = Arc::new(AtomicUsize::new(0));

    let waiting = {
      let lock = Arc::clone(&lock);
      let cancel = Arc::clone(&cancel);
      let ran = Arc::clone(&ran);
      tokio::spawn(async move {
        let result = run_locked(
          lock,
          settings,
          None,
          cancel.notified(),
          move || async move {
            ran.fetch_add(1, Ordering::SeqCst);
          },
        )
        .await;
        assert!(matches!(result, Err(RunError::Cancelled)));
      })
    };
    tokio::task::yield_now().await;
    cancel.notify_one();
    waiting.await.unwrap();
    drop(held);
    tokio::task::yield_now().await;
    assert_eq!(ran.load(Ordering::SeqCst), 0);
  }

  #[tokio::test]
  async fn cancelled_running_call_keeps_its_lock_until_it_finishes() {
    let lock = Arc::new(RwLock::new(()));
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let order = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let cancel = Arc::new(Notify::new());

    let first = {
      let lock = Arc::clone(&lock);
      let settings = settings("list_pages").unwrap();
      let started = Arc::clone(&started);
      let release = Arc::clone(&release);
      let order = Arc::clone(&order);
      let cancel = Arc::clone(&cancel);
      tokio::spawn(async move {
        let result = run_locked(
          lock,
          settings,
          None,
          cancel.notified(),
          move || async move {
            order.lock().await.push("first-start");
            started.notify_one();
            release.notified().await;
            order.lock().await.push("first-tail");
          },
        )
        .await;
        assert!(matches!(result, Err(RunError::Cancelled)));
      })
    };
    started.notified().await;
    cancel.notify_one();
    first.await.unwrap();

    let second = {
      let lock = Arc::clone(&lock);
      let settings = settings("list_pages").unwrap();
      let order = Arc::clone(&order);
      tokio::spawn(async move {
        run_locked(
          lock,
          settings,
          None,
          std::future::pending(),
          move || async move {
            order.lock().await.push("second");
          },
        )
        .await
        .unwrap();
      })
    };
    tokio::task::yield_now().await;
    assert_eq!(*order.lock().await, vec!["first-start"]);

    release.notify_one();
    let guard = tokio::time::timeout(Duration::from_secs(1), lock.write_owned())
      .await
      .unwrap();
    drop(guard);
    second.await.unwrap();
    assert_eq!(
      *order.lock().await,
      vec!["first-start", "first-tail", "second"]
    );
  }

  #[test]
  fn error_format_includes_causes_once() {
    let error = anyhow::anyhow!("outer").context("middle").context("top");
    assert_eq!(error_text(&error), "top\nCause: middle\nCause: outer");

    let cdp = chromiumoxide::error::CdpError::Io(std::io::Error::other("boom"));
    let error = anyhow::Error::new(cdp);
    assert_eq!(error_text(&error), "boom");

    let cdp = chromiumoxide::error::CdpError::Io(std::io::Error::other("boom"));
    let error = anyhow::Error::new(cdp).context("operation failed");
    assert_eq!(error_text(&error), "operation failed\nCause: boom");
  }

  async fn send_line(
    writer: &mut tokio::io::WriteHalf<tokio::io::DuplexStream>,
    value: serde_json::Value,
  ) {
    writer
      .write_all(format!("{value}\n").as_bytes())
      .await
      .unwrap();
  }

  async fn receive_response(
    reader: &mut BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    id: i64,
  ) -> serde_json::Value {
    loop {
      let mut line = String::new();
      let read = tokio::time::timeout(Duration::from_secs(2), reader.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
      assert!(read > 0, "server closed the connection");
      let message: serde_json::Value = serde_json::from_str(&line).unwrap();
      if message.get("id") == Some(&json!(id)) {
        return message;
      }
    }
  }

  #[tokio::test]
  async fn in_memory_transport_reports_errors_and_annotations() {
    let (server_io, client_io) = tokio::io::duplex(65536);
    let server = server();
    let serving = tokio::spawn(async move {
      let running = server.serve(server_io).await.unwrap();
      running.waiting().await.unwrap();
    });
    let (client_read, mut client_write) = tokio::io::split(client_io);
    let mut client_read = BufReader::new(client_read);

    send_line(
      &mut client_write,
      json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
          "protocolVersion": "2025-06-18",
          "capabilities": {},
          "clientInfo": {"name": "test", "version": "0"}
        }
      }),
    )
    .await;
    let init = receive_response(&mut client_read, 1).await;
    assert!(init.get("result").is_some(), "{init}");

    send_line(
      &mut client_write,
      json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    )
    .await;

    send_line(
      &mut client_write,
      json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/call",
        "params": {"name": "click", "arguments": {}}
      }),
    )
    .await;
    let click = receive_response(&mut client_read, 2).await;
    let result = &click["result"];
    assert_eq!(result["isError"], json!(true), "{click}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(
      text.starts_with("Input validation error: Invalid arguments for tool click:"),
      "{text}"
    );

    send_line(
      &mut client_write,
      json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {"name": "missing_tool", "arguments": {}}
      }),
    )
    .await;
    let unknown = receive_response(&mut client_read, 3).await;
    assert!(unknown.get("error").is_some(), "{unknown}");
    assert!(unknown.get("result").is_none(), "{unknown}");

    send_line(
      &mut client_write,
      json!({"jsonrpc": "2.0", "id": 4, "method": "tools/list", "params": {}}),
    )
    .await;
    let listed = receive_response(&mut client_read, 4).await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 29);
    for tool in tools {
      let name = tool["name"].as_str().unwrap();
      let annotations = &tool["annotations"];
      assert!(
        annotations["title"]
          .as_str()
          .is_some_and(|title| !title.is_empty()),
        "{name} is missing a title"
      );
      assert!(
        annotations["readOnlyHint"].is_boolean(),
        "{name} is missing readOnlyHint"
      );
    }

    drop(client_write);
    drop(client_read);
    tokio::time::timeout(Duration::from_secs(1), serving)
      .await
      .unwrap()
      .unwrap();
  }

  #[test]
  fn console_errors_group_and_limit_the_list() {
    use crate::mcp::tool_context::ConsoleMessage;

    let messages = (1..=12)
      .map(|id| ConsoleMessage {
        id,
        message_type: "error".to_owned(),
        text: format!("error {id}"),
        ..ConsoleMessage::default()
      })
      .collect();
    let text = console_errors_from(messages, 0).unwrap();
    assert!(text.starts_with("## Console errors during this call\n"));
    assert_eq!(text.matches("msgid=").count(), 10);
    assert!(text.contains("2 more not shown. Call list_console_messages to list them."));

    let messages = vec![
      ConsoleMessage {
        id: 1,
        message_type: "error".to_owned(),
        text: "same".to_owned(),
        ..ConsoleMessage::default()
      },
      ConsoleMessage {
        id: 2,
        message_type: "error".to_owned(),
        text: "same".to_owned(),
        ..ConsoleMessage::default()
      },
    ];
    let text = console_errors_from(messages, 0).unwrap();
    assert_eq!(text.matches("msgid=").count(), 1);
    assert!(text.contains("[2 times]"));

    assert!(console_errors_from(Vec::new(), 0).is_none());
  }
}
