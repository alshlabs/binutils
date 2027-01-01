use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use anyhow::Context as _;
use chromiumoxide::Browser;
use chromiumoxide::Handler;
use chromiumoxide::Page;
use chromiumoxide::cdp::browser_protocol::browser::CloseParams;
use chromiumoxide::cdp::browser_protocol::browser::GetWindowForTargetParams;
use chromiumoxide::cdp::browser_protocol::browser::SetContentsSizeParams;
use tempfile::TempDir;
use tokio::sync::RwLock;
use tokio::sync::RwLockReadGuard;
use tokio::task::JoinHandle;

use crate::browser::Viewport;

const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);
const PAGES_TIMEOUT: Duration = Duration::from_secs(2);
const PAGES_POLL_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub enum Ownership {
  Attached,
  Launched,
  Isolated { _profile: TempDir },
}

// `Browser` is not `Clone`, and only `wait` and `kill` need it mutably, so it
// sits behind a lock that callers share. Clones share the one handler task and
// the one URL-restriction task.
#[derive(Debug, Clone)]
pub struct BrowserInstance {
  browser: Arc<RwLock<Browser>>,
  handler: Arc<JoinHandle<()>>,
  url_policy: Option<Arc<JoinHandle<()>>>,
  ownership: Arc<Ownership>,
}

impl BrowserInstance {
  pub fn new(
    browser: Browser,
    handler: Handler,
    ownership: Ownership,
  ) -> Self {
    Self {
      browser: Arc::new(RwLock::new(browser)),
      handler: Arc::new(tokio::spawn(drive(handler))),
      url_policy: None,
      ownership: Arc::new(ownership),
    }
  }

  pub fn with_url_policy(
    mut self,
    url_policy: Option<JoinHandle<()>>,
  ) -> Self {
    self.url_policy = url_policy.map(Arc::new);
    self
  }

  pub fn is_alive(&self) -> bool {
    !self.handler.is_finished()
      && self
        .url_policy
        .as_ref()
        .is_none_or(|url_policy| !url_policy.is_finished())
  }

  pub async fn browser(&self) -> RwLockReadGuard<'_, Browser> {
    self.browser.read().await
  }

  // Chromiumoxide learns a browser's tabs from events that arrive after connecting,
  // so right after a connect or launch the list can still be empty.
  pub async fn pages(&self) -> Vec<Page> {
    let deadline = Instant::now() + PAGES_TIMEOUT;

    loop {
      if let Ok(pages) = self.browser().await.pages().await
        && !pages.is_empty()
      {
        return pages;
      }

      if Instant::now() >= deadline {
        return Vec::new();
      }

      tokio::time::sleep(PAGES_POLL_INTERVAL).await;
    }
  }

  pub async fn first_page(&self) -> anyhow::Result<Page> {
    self
      .pages()
      .await
      .into_iter()
      .next()
      .context("no page in the browser")
  }

  pub async fn set_contents_size(
    &self,
    viewport: Viewport,
  ) -> anyhow::Result<()> {
    let page = self
      .first_page()
      .await
      .context("no page to size the viewport of")?;
    let window = page
      .execute(GetWindowForTargetParams::default())
      .await
      .context("find the window of the first page")?;

    let params = SetContentsSizeParams {
      width: Some(i64::from(viewport.width)),
      height: Some(i64::from(viewport.height)),
      ..SetContentsSizeParams::new(window.result.window_id)
    };
    self
      .browser()
      .await
      .execute(params)
      .await
      .context("set the viewport size")?;
    Ok(())
  }

  // A launched browser is closed through Chrome so that it saves its profile, and
  // an attached one is left running. The URL restrictions end first, so that
  // closing the browser does not read as them failing. Callers still holding
  // a read guard fail once the handler stops. An isolated profile is removed
  // when the last clone is dropped, which is after this returns.
  pub async fn close(&self) -> anyhow::Result<()> {
    if let Some(url_policy) = &self.url_policy {
      url_policy.abort();
    }

    if !matches!(*self.ownership, Ownership::Attached) {
      let closing = tokio::time::timeout(
        CLOSE_TIMEOUT,
        self.browser().await.execute(CloseParams::default()),
      )
      .await;
      match closing {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => eprintln!("browser-mcp: Chrome did not confirm the close: {error}"),
        Err(_) => eprintln!("browser-mcp: Chrome did not confirm the close in time"),
      }
    }

    self.handler.abort();

    if !matches!(*self.ownership, Ownership::Attached) {
      let mut browser = self.browser.write().await;
      let exited = matches!(
        tokio::time::timeout(CLOSE_TIMEOUT, browser.wait()).await,
        Ok(Ok(_))
      );

      if !exited && browser.try_wait().context("check on chrome")?.is_none() {
        if let Some(killed) = browser.kill().await {
          killed.context("kill chrome")?;
        }
        browser.wait().await.context("wait for chrome to exit")?;
      }
    }

    Ok(())
  }
}

async fn drive(mut handler: Handler) {
  use futures_util::StreamExt as _;

  while let Some(Ok(())) = handler.next().await {}
}
