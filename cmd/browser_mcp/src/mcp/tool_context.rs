// Page IDs are small whole numbers, which JSON clients send as floats
#![allow(clippy::float_cmp)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use chromiumoxide::Browser;
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::audits::EnableParams as AuditsEnableParams;
use chromiumoxide::cdp::browser_protocol::audits::EventIssueAdded;
use chromiumoxide::cdp::browser_protocol::audits::InspectorIssue;
use chromiumoxide::cdp::browser_protocol::browser::BrowserContextId;
use chromiumoxide::cdp::browser_protocol::browser::GetVersionParams;
use chromiumoxide::cdp::browser_protocol::network::EnableParams;
use chromiumoxide::cdp::browser_protocol::network::EventLoadingFailed;
use chromiumoxide::cdp::browser_protocol::network::EventRequestWillBeSent;
use chromiumoxide::cdp::browser_protocol::network::EventResponseReceived;
use chromiumoxide::cdp::browser_protocol::network::Headers;
use chromiumoxide::cdp::browser_protocol::network::ResourceType;
use chromiumoxide::cdp::browser_protocol::page::EventFrameNavigated;
use chromiumoxide::cdp::browser_protocol::page::EventJavascriptDialogClosed;
use chromiumoxide::cdp::browser_protocol::page::EventJavascriptDialogOpening;
use chromiumoxide::cdp::browser_protocol::target::GetTargetsParams;
use chromiumoxide::cdp::browser_protocol::target::TargetId;
use chromiumoxide::cdp::browser_protocol::target::TargetInfo;
use chromiumoxide::cdp::js_protocol::runtime::CallFrame;
use chromiumoxide::cdp::js_protocol::runtime::EventConsoleApiCalled;
use chromiumoxide::cdp::js_protocol::runtime::EventExceptionThrown;
use chromiumoxide::cdp::js_protocol::runtime::RemoteObject;
use chromiumoxide::cdp::js_protocol::runtime::RemoteObjectType;
use chromiumoxide::cdp::js_protocol::runtime::StackTrace;
use futures_util::StreamExt as _;
use tokio::sync::Mutex;
use tokio::sync::RwLock;
use tokio::sync::watch;

use crate::browser::BrowserInstance;
use crate::browser::BrowserManager;

const RESTART_NOTICE: &str = "The browser was restarted; earlier page ids and uids are gone.";
const CLOSE_LOCK_TIMEOUT: Duration = Duration::from_secs(1);
const EVENT_FENCE_TIMEOUT: Duration = Duration::from_millis(250);
const BROWSER_STOPPED: &str = "The browser has stopped. Call list_pages or new_page to start it again; earlier page ids and uids are gone.";

#[derive(Debug, Clone)]
struct PageEntry {
  id: f64,
  page: Page,
  mutex: Arc<Mutex<()>>,
  snapshot: Option<PageSnapshot>,
  dialog: Arc<PageDialog>,
  console: ConsoleStorage,
  network: NetworkStorage,
}

#[derive(Debug, Clone, Default)]
pub struct PageSnapshot {
  pub uids_by_backend_node: HashMap<i64, String>,
  pub nodes_by_uid: HashMap<String, SnapshotNode>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDialog {
  pub dialog_type: String,
  pub message: String,
  pub default_prompt: Option<String>,
}

impl OpenDialog {
  fn from_event(event: &EventJavascriptDialogOpening) -> Self {
    Self {
      dialog_type: event.r#type.as_ref().to_owned(),
      message: event.message.clone(),
      default_prompt: event.default_prompt.clone(),
    }
  }

  pub fn blocked_message(&self) -> String {
    format!("A dialog is open ({}: {}).", self.dialog_type, self.message)
  }

  pub fn block_text(&self) -> String {
    let default = if self.dialog_type == "prompt" {
      format!(
        " (default value: \"{}\")",
        self.default_prompt.as_deref().unwrap_or_default()
      )
    } else {
      String::new()
    };

    format!(
      "# Open dialog\n{}: {}{}.\nCall handle_dialog to handle it before continuing.",
      self.dialog_type, self.message, default
    )
  }
}

#[derive(Debug, Default)]
pub struct DialogState {
  opened: u64,
  closed: u64,
  answered: u64,
  last: Option<OpenDialog>,
}

impl DialogState {
  pub fn on_opened(
    &mut self,
    dialog: OpenDialog,
  ) {
    self.opened = self.opened.saturating_add(1);
    self.last = Some(dialog);
  }

  pub fn on_closed(&mut self) {
    self.closed = self.closed.saturating_add(1);
  }

  pub fn open(&self) -> Option<&OpenDialog> {
    (self.opened > self.closed.max(self.answered))
      .then_some(self.last.as_ref())
      .flatten()
  }

  pub fn opened_count(&self) -> u64 {
    self.opened
  }

  pub fn mark_answered(
    &mut self,
    opened_before: u64,
  ) {
    self.answered = self.answered.max(opened_before);
  }
}

#[derive(Debug)]
pub struct PageDialog {
  state: watch::Sender<DialogState>,
}

impl PageDialog {
  fn new() -> Self {
    let (state, _) = watch::channel(DialogState::default());
    Self { state }
  }

  pub fn open(&self) -> Option<OpenDialog> {
    self.state.borrow().open().cloned()
  }

  pub fn open_with_count(&self) -> Option<(OpenDialog, u64)> {
    let state = self.state.borrow();
    Some((state.open()?.clone(), state.opened_count()))
  }

  pub fn mark_answered(
    &self,
    opened_before: u64,
  ) {
    self
      .state
      .send_modify(|state| state.mark_answered(opened_before));
  }

  pub fn subscribe(&self) -> watch::Receiver<DialogState> {
    self.state.subscribe()
  }

  fn record_opened(
    &self,
    dialog: OpenDialog,
  ) {
    self.state.send_modify(|state| state.on_opened(dialog));
  }

  fn record_closed(&self) {
    self.state.send_modify(DialogState::on_closed);
  }
}

#[derive(Debug, Clone)]
pub struct SnapshotNode {
  pub backend_node_id: Option<i64>,
  pub role: String,
}

#[derive(Debug, Clone, Default)]
pub struct ConsoleMessage {
  pub id: u64,
  pub message_type: String,
  pub text: String,
  pub args: Vec<String>,
  pub frames: Vec<ConsoleFrame>,
  pub preserved: bool,
}

#[derive(Debug, Clone)]
pub struct ConsoleFrame {
  pub function_name: String,
  pub url: String,
  pub line_number: i64,
  pub column_number: i64,
}

#[derive(Debug, Clone, Default)]
struct ConsoleStorage {
  // Index 0 is the navigation in progress; deeper entries are the preserved
  // navigations, newest first, capped so only the last three are retained.
  navigations: Vec<Vec<ConsoleMessage>>,
  next_id: u64,
}

impl ConsoleStorage {
  fn collect(
    &mut self,
    mut message: ConsoleMessage,
  ) {
    self.next_id += 1;
    message.id = self.next_id;
    if let Some(navigation) = self.navigations.first_mut() {
      navigation.push(message);
    } else {
      self.navigations.push(vec![message]);
    }
  }

  fn split(&mut self) {
    self.navigations.insert(0, Vec::new());
    self.navigations.truncate(4);
  }

  fn find(
    &self,
    id: u64,
  ) -> Option<ConsoleMessage> {
    self
      .navigations
      .iter()
      .enumerate()
      .find_map(|(index, navigation)| {
        navigation
          .iter()
          .find(|message| message.id == id)
          .cloned()
          .map(|mut message| {
            message.preserved = index > 0;
            message
          })
      })
  }

  fn messages(
    &self,
    include_preserved: bool,
  ) -> Vec<ConsoleMessage> {
    if !include_preserved {
      return self.navigations.first().cloned().unwrap_or_default();
    }

    let mut messages = Vec::new();
    for (index, navigation) in self.navigations.iter().enumerate().rev() {
      messages.extend(navigation.iter().cloned().map(|mut message| {
        message.preserved = index > 0;
        message
      }));
    }
    messages
  }
}

#[derive(Debug, Clone, Default)]
pub struct NetworkRequest {
  pub id: u64,
  pub cdp_request_id: String,
  pub method: String,
  pub url: String,
  pub status: Option<i64>,
  pub status_text: Option<String>,
  pub error_text: Option<String>,
  pub resource_type: Option<String>,
  pub request_headers: Vec<(String, String)>,
  pub response_headers: Vec<(String, String)>,
  pub is_navigation_request: bool,
  pub has_post_data: bool,
  pub mime_type: Option<String>,
  pub preserved: bool,
  pub redirect_chain: Vec<RedirectHop>,
}

#[derive(Debug, Clone, Default)]
pub struct RedirectHop {
  pub reqid: u64,
  pub method: String,
  pub url: String,
  pub status: String,
}

#[derive(Debug, Clone, Default)]
struct NetworkStorage {
  navigations: Vec<Vec<NetworkRequest>>,
  next_id: u64,
}

impl NetworkStorage {
  fn collect(
    &mut self,
    mut request: NetworkRequest,
  ) {
    self.next_id += 1;
    request.id = self.next_id;
    let Some(navigation) = self.navigations.first_mut() else {
      self.navigations.push(vec![request]);
      return;
    };
    navigation.push(request);
    let excess = navigation.len().saturating_sub(1_000);
    navigation.drain(..excess);
  }

  // Upstream overrides the console split rule: the request that starts the new
  // navigation is emitted before the frameNavigated event that ends the old
  // one, so the trailing run from the last main-frame navigation request moves
  // into the new bucket together with that request itself.
  fn split(&mut self) {
    let mut carried = Vec::new();
    if let Some(navigation) = self.navigations.first_mut()
      && let Some(index) = navigation
        .iter()
        .rposition(|request| request.is_navigation_request)
    {
      carried = navigation.split_off(index);
    }

    self.navigations.insert(0, carried);
    self.navigations.truncate(4);
  }

  fn find(
    &self,
    id: u64,
  ) -> Option<NetworkRequest> {
    self
      .navigations
      .iter()
      .enumerate()
      .find_map(|(index, navigation)| {
        navigation
          .iter()
          .find(|request| request.id == id)
          .cloned()
          .map(|mut request| {
            request.preserved = index > 0;
            request
          })
      })
  }

  fn requests(
    &self,
    include_preserved: bool,
  ) -> Vec<NetworkRequest> {
    if !include_preserved {
      return self.navigations.first().cloned().unwrap_or_default();
    }

    let mut requests = Vec::new();
    for (index, navigation) in self.navigations.iter().enumerate().rev() {
      requests.extend(navigation.iter().cloned().map(|mut request| {
        request.preserved = index > 0;
        request
      }));
    }
    requests
  }
}

#[derive(Debug, Clone)]
pub struct RecordedTrace {
  pub url: String,
  pub raw: Vec<u8>,
  pub events: Vec<serde_json::Value>,
  pub event_count: usize,
  pub duration_seconds: f64,
  pub insights: Vec<TraceInsightSet>,
}

#[derive(Debug, Clone, Default)]
pub struct TraceInsightSet {
  pub insight_set_id: String,
  pub url: String,
  pub insights: HashMap<String, TraceInsight>,
}

#[derive(Debug, Clone, Default)]
pub struct TraceInsight {
  pub name: String,
  pub title: String,
  pub description: String,
  pub metrics: Vec<(String, f64)>,
}

#[derive(Debug, Clone)]
pub struct ToolContext {
  browser: Arc<Mutex<Option<BrowserInstance>>>,
  browser_manager: BrowserManager,
  restarted: Arc<Mutex<bool>>,
  isolated_contexts: Arc<Mutex<HashMap<String, BrowserContextId>>>,
  pages: Arc<Mutex<Vec<PageEntry>>>,
  selected_page: Arc<Mutex<Option<f64>>>,
  closed_targets: Arc<Mutex<Vec<TargetId>>>,
  next_page_id: Arc<Mutex<f64>>,
  next_snapshot_id: Arc<Mutex<u64>>,
  running_performance_trace: Arc<Mutex<bool>>,
  recorded_traces: Arc<Mutex<Vec<RecordedTrace>>>,
  lock: Arc<RwLock<()>>,
}

impl ToolContext {
  pub fn new(browser_manager: BrowserManager) -> Self {
    Self {
      browser: Arc::new(Mutex::new(None)),
      browser_manager,
      restarted: Arc::new(Mutex::new(false)),
      isolated_contexts: Arc::new(Mutex::new(HashMap::new())),
      pages: Arc::new(Mutex::new(Vec::new())),
      selected_page: Arc::new(Mutex::new(None)),
      closed_targets: Arc::new(Mutex::new(Vec::new())),
      next_page_id: Arc::new(Mutex::new(1.0)),
      next_snapshot_id: Arc::new(Mutex::new(1)),
      running_performance_trace: Arc::new(Mutex::new(false)),
      recorded_traces: Arc::new(Mutex::new(Vec::new())),
      lock: Arc::new(RwLock::new(())),
    }
  }

  pub async fn is_running_performance_trace(&self) -> bool {
    *self.running_performance_trace.lock().await
  }

  pub async fn set_running_performance_trace(
    &self,
    running: bool,
  ) {
    *self.running_performance_trace.lock().await = running;
  }

  pub async fn store_trace_recording(
    &self,
    trace: RecordedTrace,
  ) {
    let mut traces = self.recorded_traces.lock().await;
    traces.push(trace);
    // Only the most recent recording is reachable, so retaining more would leak
    // a full raw trace per run for the life of the session.
    if traces.len() > 1 {
      let excess = traces.len() - 1;
      traces.drain(..excess);
    }
  }

  pub async fn last_recorded_trace(&self) -> Option<RecordedTrace> {
    self.recorded_traces.lock().await.last().cloned()
  }

  // The browser is launched or attached on first use and then held for the life
  // of the process, so a session that only lists tools never starts Chrome. When
  // the held browser has stopped, everything tied to it is forgotten and a new one
  // is started.
  pub async fn browser(&self) -> Result<BrowserInstance, chromiumoxide::error::CdpError> {
    let mut browser = self.browser.lock().await;
    if let Some(instance) = browser.as_ref()
      && instance.is_alive()
    {
      return Ok(instance.clone());
    }

    if let Some(stopped) = browser.take() {
      if let Err(error) = stopped.close().await {
        eprintln!("browser-mcp: could not clean up the stopped browser: {error:#}");
      }
      self.forget_browser().await;
    }

    let connected = self
      .browser_manager
      .start()
      .await
      .map_err(|error| chromiumoxide::error::CdpError::msg(format!("{error:#}")))?;
    *browser = Some(connected.clone());
    Ok(connected)
  }

  async fn forget_browser(&self) {
    self.pages.lock().await.clear();
    *self.selected_page.lock().await = None;
    self.closed_targets.lock().await.clear();
    self.isolated_contexts.lock().await.clear();
    *self.running_performance_trace.lock().await = false;
    self.recorded_traces.lock().await.clear();
    *self.restarted.lock().await = true;
  }

  pub async fn take_restart_notice(&self) -> Option<&'static str> {
    let mut restarted = self.restarted.lock().await;
    std::mem::take(&mut *restarted).then_some(RESTART_NOTICE)
  }

  // A launch that is still starting holds this lock, and shutdown waits for it so
  // that its Chrome and profile are cleaned up with the rest. A connect can take as
  // long as its connect timeout, so shutdown does not wait for that.
  pub async fn close(&self) -> anyhow::Result<()> {
    let lock = self.browser.lock();
    let mut browser = if self.browser_manager.launches() {
      lock.await
    } else {
      tokio::time::timeout(CLOSE_LOCK_TIMEOUT, lock)
        .await
        .context("a browser is still connecting, so it was not closed")?
    };
    let Some(browser) = browser.take() else {
      return Ok(());
    };
    browser.close().await
  }

  pub async fn with_browser<T>(
    &self,
    f: impl AsyncFnOnce(&Browser) -> T,
  ) -> Result<T, chromiumoxide::error::CdpError> {
    let instance = self.browser().await?;
    let browser = instance.browser().await;
    Ok(f(&browser).await)
  }

  pub async fn isolated_context(
    &self,
    name: &str,
  ) -> Option<BrowserContextId> {
    self.isolated_contexts.lock().await.get(name).cloned()
  }

  pub async fn set_isolated_context(
    &self,
    name: String,
    id: BrowserContextId,
  ) {
    self.isolated_contexts.lock().await.insert(name, id);
  }

  pub async fn register_page(
    &self,
    page: Page,
  ) -> f64 {
    let mut next_page_id = self.next_page_id.lock().await;
    let id = *next_page_id;
    *next_page_id += 1.0;
    drop(next_page_id);

    let dialog = Arc::new(PageDialog::new());
    self.pages.lock().await.push(PageEntry {
      id,
      page: page.clone(),
      mutex: Arc::new(Mutex::new(())),
      snapshot: None,
      dialog: Arc::clone(&dialog),
      console: ConsoleStorage::default(),
      network: NetworkStorage::default(),
    });

    watch_dialogs(page.clone(), dialog);
    collect_console_messages(page.clone(), id, Arc::clone(&self.pages));
    collect_network_requests(page, id, Arc::clone(&self.pages));

    id
  }

  pub(crate) fn lock(&self) -> Arc<RwLock<()>> {
    Arc::clone(&self.lock)
  }

  pub(crate) async fn page_mutex(
    &self,
    id: f64,
  ) -> Option<Arc<Mutex<()>>> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == id)
      .map(|entry| Arc::clone(&entry.mutex))
  }

  // Reading the registry never starts the browser: a page can only have been
  // registered by a call that already started it.
  pub async fn page(
    &self,
    id: f64,
  ) -> Option<Page> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == id)
      .map(|entry| entry.page.clone())
  }

  // Never starts the browser, so a stopped one is reported here instead.
  pub async fn require_page(
    &self,
    id: f64,
  ) -> anyhow::Result<Page> {
    let stopped = self
      .browser
      .lock()
      .await
      .as_ref()
      .is_some_and(|browser| !browser.is_alive());
    if stopped {
      anyhow::bail!(BROWSER_STOPPED);
    }

    let Some(page) = self.page(id).await else {
      anyhow::bail!("No page found with id {id}");
    };
    Ok(page)
  }

  // Ids are never reused, so a selection left pointing at a closed page can
  // never mark a different one.
  pub async fn selected_page(&self) -> Option<f64> {
    *self.selected_page.lock().await
  }

  pub async fn set_selected_page(
    &self,
    id: f64,
  ) {
    *self.selected_page.lock().await = Some(id);
  }

  // Starts the browser if it is not running yet, then brings the page registry
  // in line with the tabs the browser actually has: unseen tabs are registered
  // so the returned ids work with every other tool, and tabs that have gone away
  // are forgotten.
  pub async fn browser_pages(&self) -> Result<Vec<(f64, Page)>, chromiumoxide::error::CdpError> {
    let browser = self.browser().await?;
    let mut pages = browser.pages().await;
    pages.sort_by(|left, right| left.target_id().inner().cmp(right.target_id().inner()));

    {
      let mut closed = self.closed_targets.lock().await;
      closed.retain(|target_id| pages.iter().any(|page| page.target_id() == target_id));
      pages.retain(|page| !closed.contains(page.target_id()));
    }

    let alive = pages
      .iter()
      .map(|page| page.target_id().clone())
      .collect::<Vec<_>>();

    let known = {
      let mut registry = self.pages.lock().await;
      let known = registry
        .iter()
        .map(|entry| (entry.page.target_id().clone(), entry.id))
        .collect::<Vec<_>>();
      registry.retain(|entry| alive.contains(entry.page.target_id()));
      known
    };

    let mut listed = Vec::new();
    for page in pages {
      let Ok(Some(url)) = page.url().await else {
        continue;
      };
      if !is_allowed_url(&url) {
        continue;
      }

      let id = match known
        .iter()
        .find(|(target_id, _)| target_id == page.target_id())
      {
        Some((_, id)) => *id,
        None => self.register_page(page.clone()).await,
      };

      listed.push((id, page));
    }

    listed.sort_by(|(left, _), (right, _)| left.total_cmp(right));

    let mut selected = self.selected_page.lock().await;
    if selected.is_some_and(|id| !listed.iter().any(|(listed, _)| *listed == id)) {
      *selected = None;
    }

    Ok(listed)
  }

  pub(crate) async fn target_infos(
    &self
  ) -> Result<HashMap<String, TargetInfo>, chromiumoxide::error::CdpError> {
    let instance = self.browser().await?;
    let browser = instance.browser().await;
    let response = browser.execute(GetTargetsParams::default()).await?;
    Ok(
      response
        .result
        .target_infos
        .into_iter()
        .map(|target| (target.target_id.inner().clone(), target))
        .collect(),
    )
  }

  pub async fn page_count(&self) -> usize {
    self.pages.lock().await.len()
  }

  // The browser keeps reporting a target for a moment after it is closed, so the
  // target is remembered here until the browser stops mentioning it. Without
  // that, a listing straight after a close re-registers the dying target under a
  // fresh id and offers a page that cannot be used.
  pub async fn drop_page_by_target(
    &self,
    target_id: &TargetId,
  ) {
    self
      .pages
      .lock()
      .await
      .retain(|entry| entry.page.target_id() != target_id);

    self.closed_targets.lock().await.push(target_id.clone());
  }

  pub async fn console_messages(
    &self,
    page_id: f64,
    include_preserved: bool,
  ) -> Vec<ConsoleMessage> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .map_or_default(|entry| entry.console.messages(include_preserved))
  }

  pub async fn console_message(
    &self,
    page_id: f64,
    msgid: u64,
  ) -> Option<ConsoleMessage> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .and_then(|entry| entry.console.find(msgid))
  }

  pub async fn network_requests(
    &self,
    page_id: f64,
    include_preserved: bool,
  ) -> Vec<NetworkRequest> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .map_or_default(|entry| entry.network.requests(include_preserved))
  }

  pub async fn network_request(
    &self,
    page_id: f64,
    reqid: u64,
  ) -> Option<NetworkRequest> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .and_then(|entry| entry.network.find(reqid))
  }

  pub(crate) async fn page_dialog(
    &self,
    page_id: f64,
  ) -> Option<Arc<PageDialog>> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .map(|entry| Arc::clone(&entry.dialog))
  }

  async fn browser_stopped(&self) -> bool {
    self
      .browser
      .lock()
      .await
      .as_ref()
      .is_some_and(|browser| !browser.is_alive())
  }

  pub async fn open_dialog(
    &self,
    page_id: f64,
  ) -> Option<OpenDialog> {
    if self.browser_stopped().await {
      return None;
    }
    let dialog = self.page_dialog(page_id).await?;
    dialog.open()
  }

  pub(crate) async fn latest_console_message_id(
    &self,
    page_id: f64,
  ) -> Option<u64> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .map(|entry| entry.console.next_id)
  }

  // chromiumoxide flushes event listeners a loop turn after delivering a
  // command response, so one browser-level round trip fences earlier events
  // without touching the renderer that an open dialog or busy page may block.
  pub(crate) async fn fence_events(&self) {
    let instance = {
      let browser = self.browser.lock().await;
      match browser.as_ref() {
        Some(instance) if instance.is_alive() => instance.clone(),
        _ => return,
      }
    };

    let probe = async {
      let browser = instance.browser().await;
      browser.execute(GetVersionParams::default()).await
    };

    match tokio::time::timeout(EVENT_FENCE_TIMEOUT, probe).await {
      Ok(Ok(_)) => {
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
      }
      Ok(Err(error)) => {
        eprintln!("browser-mcp: could not wait for pending browser events: {error}");
      }
      Err(_) => eprintln!("browser-mcp: timed out waiting for pending browser events"),
    }
  }

  pub async fn begin_snapshot(
    &self,
    page_id: f64,
  ) -> (u64, HashMap<i64, String>) {
    let mut next_snapshot_id = self.next_snapshot_id.lock().await;
    let snapshot_id = *next_snapshot_id;
    *next_snapshot_id += 1;
    drop(next_snapshot_id);

    let previous = self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .and_then(|entry| entry.snapshot.as_ref())
      .map_or_default(|snapshot| snapshot.uids_by_backend_node.clone());

    (snapshot_id, previous)
  }

  pub async fn backend_node_for_uid(
    &self,
    page_id: f64,
    uid: &str,
  ) -> Option<i64> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .and_then(|entry| entry.snapshot.as_ref())
      .and_then(|snapshot| {
        snapshot
          .uids_by_backend_node
          .iter()
          .find(|(_, value)| value.as_str() == uid)
          .map(|(backend_node_id, _)| *backend_node_id)
      })
  }

  pub async fn uids_by_backend_node(
    &self,
    page_id: f64,
  ) -> HashMap<i64, String> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .and_then(|entry| entry.snapshot.as_ref())
      .map_or_default(|snapshot| snapshot.uids_by_backend_node.clone())
  }

  pub async fn node_for_uid(
    &self,
    page_id: f64,
    uid: &str,
  ) -> Option<SnapshotNode> {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .and_then(|entry| entry.snapshot.as_ref())
      .and_then(|snapshot| snapshot.nodes_by_uid.get(uid).cloned())
  }

  pub async fn has_snapshot(
    &self,
    page_id: f64,
  ) -> bool {
    self
      .pages
      .lock()
      .await
      .iter()
      .find(|entry| entry.id == page_id)
      .is_some_and(|entry| entry.snapshot.is_some())
  }

  pub async fn store_snapshot(
    &self,
    page_id: f64,
    snapshot: PageSnapshot,
  ) {
    let mut pages = self.pages.lock().await;
    if let Some(entry) = pages.iter_mut().find(|entry| entry.id == page_id) {
      entry.snapshot = Some(snapshot);
    }
  }
}

fn watch_dialogs(
  page: Page,
  dialog: Arc<PageDialog>,
) {
  // The dialog events fire during whatever tool call triggers them, so the
  // subscriptions must be live from page registration rather than from
  // handle_dialog, which would already be too late to observe them.
  tokio::spawn(async move {
    let Ok(mut opening) = page.event_listener::<EventJavascriptDialogOpening>().await else {
      return;
    };
    let Ok(mut closed) = page.event_listener::<EventJavascriptDialogClosed>().await else {
      return;
    };

    loop {
      tokio::select! {
        event = opening.next() => {
          let Some(event) = event else {
            return;
          };
          dialog.record_opened(OpenDialog::from_event(&event));
        }
        event = closed.next() => {
          if event.is_none() {
            return;
          }
          dialog.record_closed();
        }
      }
    }
  });
}

fn collect_console_messages(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  // Console events only carry data while a listener is attached, so the
  // subscriptions have to exist from page registration rather than from the
  // list_console_messages call that reads them.
  watch_console_api_calls(page.clone(), page_id, Arc::clone(&pages));
  watch_exceptions(page.clone(), page_id, Arc::clone(&pages));
  collect_browser_issues(page.clone(), page_id, Arc::clone(&pages));
  watch_navigations(page, page_id, pages);
}

// Issues come from the browser rather than from page script, and are also read
// back through the console tools as the `issue` type.
fn collect_browser_issues(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  tokio::spawn(async move {
    let _ = page.execute(AuditsEnableParams::default()).await;

    let Ok(mut events) = page.event_listener::<EventIssueAdded>().await else {
      return;
    };

    while let Some(event) = events.next().await {
      let message = ConsoleMessage {
        message_type: "issue".to_owned(),
        text: format_issue(&event.issue),
        ..ConsoleMessage::default()
      };

      push_console_message(&pages, page_id, message).await;
    }
  });
}

// DevTools renders an issue with prose that lives in its frontend. The protocol
// carries the issue code and the single detail the issue was raised with, so
// that, and not an invented description, is what is reported.
fn format_issue(issue: &InspectorIssue) -> String {
  let code = serde_json::to_value(&issue.code)
    .ok()
    .and_then(|code| code.as_str().map(str::to_owned))
    .unwrap_or_else(|| "Issue".to_owned());

  match serde_json::to_string(&issue.details) {
    Ok(details) if details != "{}" => format!("{code}: {details}"),
    _ => code,
  }
}

fn watch_console_api_calls(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  tokio::spawn(async move {
    let Ok(mut events) = page.event_listener::<EventConsoleApiCalled>().await else {
      return;
    };

    while let Some(event) = events.next().await {
      let args = event
        .args
        .iter()
        .map(format_remote_object)
        .collect::<Vec<_>>();

      let message = ConsoleMessage {
        message_type: normalize_type(event.r#type.as_ref()),
        text: args.join(" "),
        args,
        frames: stack_frames(event.stack_trace.as_ref()),
        ..ConsoleMessage::default()
      };

      push_console_message(&pages, page_id, message).await;
    }
  });
}

fn watch_exceptions(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  tokio::spawn(async move {
    let Ok(mut events) = page.event_listener::<EventExceptionThrown>().await else {
      return;
    };

    while let Some(event) = events.next().await {
      let details = &event.exception_details;
      let exception = details.exception.as_ref().map(format_remote_object);
      let location = exception_location(details);

      let text = match (exception, details.text.as_str()) {
        (Some(exception), "Uncaught") => match location {
          Some(location) => format!("Uncaught {exception}\n    at {location}"),
          None => format!("Uncaught {exception}"),
        },
        (_, text) => text.to_owned(),
      };

      let message = ConsoleMessage {
        message_type: "error".to_owned(),
        text,
        args: Vec::new(),
        frames: stack_frames(details.stack_trace.as_ref()),
        ..ConsoleMessage::default()
      };

      push_console_message(&pages, page_id, message).await;
    }
  });
}

fn exception_location(
  details: &chromiumoxide::cdp::js_protocol::runtime::ExceptionDetails
) -> Option<String> {
  let url = details.url.clone().unwrap_or_default();
  let line = details.line_number.saturating_add(1);
  let column = details.column_number.saturating_add(1);

  if url.is_empty() && line <= 1 && column <= 1 {
    return None;
  }

  Some(format!("{url}:{line}:{column}"))
}

fn normalize_type(r#type: &str) -> String {
  match r#type {
    "warning" => "warn".to_owned(),
    other => other.to_owned(),
  }
}

fn watch_navigations(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  tokio::spawn(async move {
    let Ok(mut events) = page.event_listener::<EventFrameNavigated>().await else {
      return;
    };

    while let Some(event) = events.next().await {
      // Only main-frame navigations rotate the preserved history; sub-frame
      // navigations would otherwise discard the messages still on screen.
      if event.frame.parent_id.is_some() {
        continue;
      }

      let mut pages = pages.lock().await;
      if let Some(entry) = pages.iter_mut().find(|entry| entry.id == page_id) {
        entry.console.split();
        entry.network.split();
      }
    }
  });
}

fn collect_network_requests(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  // Network events are only delivered while Network.enable is in effect and a
  // listener is attached, so both are established at page registration rather
  // than from the list_network_requests call that reads the storage.
  watch_network_responses(page.clone(), page_id, Arc::clone(&pages));
  watch_network_failures(page.clone(), page_id, Arc::clone(&pages));

  tokio::spawn(async move {
    let _ = page.execute(EnableParams::default()).await;

    let Ok(mut events) = page.event_listener::<EventRequestWillBeSent>().await else {
      return;
    };

    // Resolved per event: a cross-process navigation can replace the frame, and
    // a one-shot lookup at registration time may briefly return nothing.
    let mut main_frame = None;

    while let Some(event) = events.next().await {
      let frame_id = event
        .frame_id
        .as_ref()
        .map(|frame| frame.as_ref().to_owned());
      let is_document = event.r#type == Some(ResourceType::Document);

      if is_document || main_frame.is_none() {
        main_frame = page.mainframe().await.ok().flatten();
      }

      let request = NetworkRequest {
        cdp_request_id: event.request_id.as_ref().to_owned(),
        method: event.request.method.clone(),
        url: event.request.url.clone(),
        status: None,
        resource_type: event.r#type.as_ref().map(|kind| kind.as_ref().to_owned()),
        request_headers: header_pairs(&event.request.headers),
        is_navigation_request: is_document
          && frame_id.as_deref() == main_frame.as_ref().map(std::convert::AsRef::as_ref),
        has_post_data: event.request.has_post_data.unwrap_or(false),
        ..NetworkRequest::default()
      };

      push_network_request(&pages, page_id, &event, request).await;
    }
  });
}

fn watch_network_responses(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  tokio::spawn(async move {
    let Ok(mut events) = page.event_listener::<EventResponseReceived>().await else {
      return;
    };

    while let Some(event) = events.next().await {
      let response = &event.response;
      update_network_request(&pages, page_id, event.request_id.as_ref(), |request| {
        request.status = Some(response.status);
        request.status_text = Some(response.status_text.clone());
        request.response_headers = header_pairs(&response.headers);
        request.mime_type = Some(response.mime_type.clone());
        request.resource_type = Some(event.r#type.as_ref().to_owned());
        request.error_text = None;
      })
      .await;
    }
  });
}

fn watch_network_failures(
  page: Page,
  page_id: f64,
  pages: Arc<Mutex<Vec<PageEntry>>>,
) {
  tokio::spawn(async move {
    let Ok(mut events) = page.event_listener::<EventLoadingFailed>().await else {
      return;
    };

    while let Some(event) = events.next().await {
      update_network_request(&pages, page_id, event.request_id.as_ref(), |request| {
        request.error_text = Some(event.error_text.clone());
      })
      .await;
    }
  });
}

async fn push_network_request(
  pages: &Arc<Mutex<Vec<PageEntry>>>,
  page_id: f64,
  event: &EventRequestWillBeSent,
  request: NetworkRequest,
) {
  let mut pages = pages.lock().await;
  let Some(entry) = pages.iter_mut().find(|entry| entry.id == page_id) else {
    return;
  };

  let previous = entry
    .network
    .navigations
    .iter_mut()
    .flat_map(|navigation| navigation.iter_mut())
    .rev()
    .find(|previous| previous.cdp_request_id == request.cdp_request_id);

  let mut request = request;
  request.redirect_chain = redirect_chain(event, previous);
  entry.network.collect(request);
}

async fn update_network_request(
  pages: &Arc<Mutex<Vec<PageEntry>>>,
  page_id: f64,
  cdp_request_id: &str,
  update: impl FnOnce(&mut NetworkRequest),
) {
  let mut pages = pages.lock().await;
  let Some(entry) = pages.iter_mut().find(|entry| entry.id == page_id) else {
    return;
  };

  for navigation in &mut entry.network.navigations {
    if let Some(request) = navigation
      .iter_mut()
      .find(|request| request.cdp_request_id == cdp_request_id)
    {
      update(request);
      return;
    }
  }
}

// CDP reuses the same requestId along a redirect chain and reports each hop only
// as a `redirectResponse` on the event that replaces it, so the hop is recorded
// against the request already stored under that id. The member carries the chain
// accumulated so far, which the replacing request inherits.
fn redirect_chain(
  event: &EventRequestWillBeSent,
  previous: Option<&mut NetworkRequest>,
) -> Vec<RedirectHop> {
  let (Some(response), Some(previous)) = (event.redirect_response.as_ref(), previous) else {
    return Vec::new();
  };

  previous.status = Some(response.status);
  previous.status_text = Some(response.status_text.clone());
  previous.response_headers = header_pairs(&response.headers);
  previous.mime_type = Some(response.mime_type.clone());

  let mut chain = previous.redirect_chain.clone();
  chain.push(RedirectHop {
    reqid: previous.id,
    method: previous.method.clone(),
    url: previous.url.clone(),
    status: response.status.to_string(),
  });

  chain
}

fn header_pairs(headers: &Headers) -> Vec<(String, String)> {
  headers.inner().as_object().map_or_default(|headers| {
    headers
      .iter()
      .map(|(name, value)| (name.clone(), header_value(value)))
      .collect()
  })
}

fn header_value(value: &serde_json::Value) -> String {
  value
    .as_str()
    .map_or_else(|| value.to_string(), str::to_owned)
}

async fn push_console_message(
  pages: &Arc<Mutex<Vec<PageEntry>>>,
  page_id: f64,
  message: ConsoleMessage,
) {
  let mut pages = pages.lock().await;
  if let Some(entry) = pages.iter_mut().find(|entry| entry.id == page_id) {
    entry.console.collect(message);
  }
}

fn stack_frames(stack_trace: Option<&StackTrace>) -> Vec<ConsoleFrame> {
  stack_trace.map_or_default(|trace| trace.call_frames.iter().map(console_frame).collect())
}

fn console_frame(frame: &CallFrame) -> ConsoleFrame {
  ConsoleFrame {
    function_name: frame.function_name.clone(),
    url: frame.url.clone(),
    line_number: frame.line_number.saturating_add(1),
    column_number: frame.column_number.saturating_add(1),
  }
}

// Chrome's internal, DevTools and extension pages are hidden from listings, except
// the new tab and inspect pages.
fn is_allowed_url(url: &str) -> bool {
  let url = url.to_ascii_lowercase();
  let Some((scheme, rest)) = url.split_once(':') else {
    return false;
  };

  match scheme {
    "chrome" => {
      let host = rest
        .trim_start_matches("//")
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
      matches!(host, "newtab" | "new-tab-page" | "inspect")
    }
    "chrome-untrusted" | "chrome-extension" | "devtools" => false,
    _ => true,
  }
}

fn format_remote_object(object: &RemoteObject) -> String {
  if let Some(value) = object.value.as_ref() {
    return match object.r#type {
      RemoteObjectType::String => value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned),
      _ => value.to_string(),
    };
  }

  if let Some(value) = object.unserializable_value.as_ref() {
    return value.as_ref().to_owned();
  }

  object
    .description
    .clone()
    .unwrap_or_else(|| format!("JSHandle@{}", object.r#type.as_ref()))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use chromiumoxide::cdp::js_protocol::runtime::CallFrame;
  use serde_json::json;

  use super::DialogState;
  use super::OpenDialog;
  use super::console_frame;
  use super::is_allowed_url;

  #[test]
  fn console_frames_report_one_based_positions() {
    let frame: CallFrame = serde_json::from_value(json!({
      "functionName": "f",
      "scriptId": "1",
      "url": "https://example.com/app.js",
      "lineNumber": 4,
      "columnNumber": 9
    }))
    .unwrap();

    let frame = console_frame(&frame);

    assert_eq!((frame.line_number, frame.column_number), (5, 10));
  }

  #[test]
  fn internal_pages_are_hidden_except_the_new_tab_and_inspect() {
    assert!(is_allowed_url("https://example.com/"));
    assert!(is_allowed_url("about:blank"));
    assert!(is_allowed_url("chrome://newtab/"));
    assert!(is_allowed_url("chrome://new-tab-page/"));
    assert!(is_allowed_url("chrome://inspect/#devices"));

    assert!(!is_allowed_url("chrome://new-tab-page-third-party/"));
    assert!(!is_allowed_url("chrome://settings/"));
    assert!(!is_allowed_url("chrome-untrusted://terminal/"));
    assert!(!is_allowed_url("chrome-extension://abcdef/popup.html"));
    assert!(!is_allowed_url(
      "devtools://devtools/bundled/inspector.html"
    ));
    assert!(!is_allowed_url(""));
  }
  fn dialog(
    dialog_type: &str,
    message: &str,
  ) -> OpenDialog {
    OpenDialog {
      dialog_type: dialog_type.to_owned(),
      message: message.to_owned(),
      default_prompt: None,
    }
  }

  #[test]
  fn answering_the_first_dialog_leaves_the_second_open() {
    let mut state = DialogState::default();
    state.on_opened(dialog("alert", "1"));
    let first = state.opened_count();
    state.mark_answered(first);
    assert!(state.open().is_none());

    state.on_opened(dialog("alert", "2"));
    assert_eq!(
      state.open().map(|dialog| dialog.message.as_str()),
      Some("2")
    );

    state.on_closed();
    state.on_closed();
    assert!(state.open().is_none());
  }

  #[test]
  fn two_opened_events_before_the_first_closed_event_leave_the_second_open() {
    let mut state = DialogState::default();
    state.on_opened(dialog("alert", "1"));
    state.on_opened(dialog("alert", "2"));
    state.on_closed();
    assert_eq!(
      state.open().map(|dialog| dialog.message.as_str()),
      Some("2")
    );
  }

  #[test]
  fn two_opened_events_with_the_first_answered_before_its_closed_event_leave_the_second_open() {
    let mut state = DialogState::default();
    state.on_opened(dialog("alert", "1"));
    let first = state.opened_count();
    state.mark_answered(first);
    state.on_opened(dialog("alert", "2"));
    state.on_closed();
    assert_eq!(
      state.open().map(|dialog| dialog.message.as_str()),
      Some("2")
    );
  }

  #[test]
  fn closed_event_before_its_opened_event_leaves_no_dialog_open() {
    let mut state = DialogState::default();
    state.on_closed();
    state.on_opened(dialog("alert", "1"));
    assert!(state.open().is_none());
  }

  #[test]
  fn answered_then_late_closed_event_does_not_hide_the_next_dialog() {
    let mut state = DialogState::default();
    state.on_opened(dialog("alert", "1"));
    let first = state.opened_count();
    state.mark_answered(first);
    state.on_closed();
    state.on_opened(dialog("alert", "2"));
    assert_eq!(
      state.open().map(|dialog| dialog.message.as_str()),
      Some("2")
    );
  }

  #[test]
  fn dialog_text_names_alert_and_prompt_defaults() {
    let alert = dialog("alert", "hi");
    assert_eq!(alert.blocked_message(), "A dialog is open (alert: hi).");
    assert_eq!(
      alert.block_text(),
      "# Open dialog\nalert: hi.\nCall handle_dialog to handle it before continuing."
    );

    let prompt = OpenDialog {
      dialog_type: "prompt".to_owned(),
      message: "q".to_owned(),
      default_prompt: Some("d".to_owned()),
    };
    assert_eq!(prompt.blocked_message(), "A dialog is open (prompt: q).");
    assert_eq!(
      prompt.block_text(),
      "# Open dialog\nprompt: q (default value: \"d\").\nCall handle_dialog to handle it before continuing."
    );
  }
}
