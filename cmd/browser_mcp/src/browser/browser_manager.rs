use std::io;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context as _;
use chromiumoxide::Browser;
use chromiumoxide::BrowserConfig;
use chromiumoxide::Handler;
use chromiumoxide::error::CdpError;
use chromiumoxide::handler::HandlerConfig;

use crate::browser::BrowserInstance;
use crate::browser::Channel;
use crate::browser::Ownership;
use crate::browser::chrome_binary_default;
use crate::browser::chrome_user_data_dir;
use crate::browser::devtools_active_port_ws_url;
use crate::browser::start_url_policy;

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_ATTEMPTS: u32 = 3;
const CONNECT_RETRY_DELAY: Duration = Duration::from_millis(250);
// Puppeteer's default, which upstream keeps. It must exceed the 120 s that
// take_heapsnapshot waits for its own snapshot.
const PROTOCOL_TIMEOUT: Duration = Duration::from_secs(180);

const PROFILE_IN_USE: &str = "Failed to create a ProcessSingleton";
const PROFILE_IN_USE_OTHER_OS: &str = "profile appears to be in use";
const OPENED_IN_EXISTING_SESSION: &str = "Opening in existing browser session";
const MISSING_DISPLAY: &str = "Missing X server or $DISPLAY";

// Chromium's default switches, as chromiumoxide lists them. They are passed
// explicitly so that --ignore-default-chrome-arg can drop single ones.
const DEFAULT_ARGS: [&str; 24] = [
  "--disable-background-networking",
  "--enable-features=NetworkService,NetworkServiceInProcess",
  "--disable-background-timer-throttling",
  "--disable-backgrounding-occluded-windows",
  "--disable-breakpad",
  "--disable-client-side-phishing-detection",
  "--disable-component-extensions-with-background-pages",
  "--disable-default-apps",
  "--disable-dev-shm-usage",
  "--disable-features=TranslateUI",
  "--disable-hang-monitor",
  "--disable-ipc-flooding-protection",
  "--disable-popup-blocking",
  "--disable-prompt-on-repost",
  "--disable-renderer-backgrounding",
  "--disable-sync",
  "--force-color-profile=srgb",
  "--metrics-recording-only",
  "--no-first-run",
  "--enable-automation",
  "--password-store=basic",
  "--use-mock-keychain",
  "--enable-blink-features=IdleDetection",
  "--lang=en_US",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Viewport {
  pub width: u32,
  pub height: u32,
}

#[derive(Debug, Clone, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct BrowserOptions {
  pub chrome_binary_path: Option<PathBuf>,
  pub channel: Channel,
  pub headless: bool,
  pub auto_connect: bool,
  pub browser_url: Option<String>,
  pub ws_endpoint: Option<String>,
  pub isolated: bool,
  pub user_data_dir: Option<PathBuf>,
  pub proxy_server: Option<String>,
  pub accept_insecure_certs: bool,
  pub chrome_args: Vec<String>,
  pub ignore_default_chrome_args: Vec<String>,
  pub viewport: Option<Viewport>,
  pub blocked_url_patterns: Vec<String>,
  pub allowed_url_patterns: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BrowserManager {
  options: BrowserOptions,
}

impl BrowserManager {
  pub fn new(options: BrowserOptions) -> Self {
    Self { options }
  }

  // Whether `start` launches a browser, as opposed to attaching to one that is running.
  pub fn launches(&self) -> bool {
    self.options.browser_url.is_none()
      && self.options.ws_endpoint.is_none()
      && !self.options.auto_connect
  }

  // Starts a new browser every time it is called. The caller keeps the one it gets.
  pub async fn start(&self) -> anyhow::Result<BrowserInstance> {
    let options = &self.options;

    if let Some(endpoint) = options
      .browser_url
      .as_ref()
      .or(options.ws_endpoint.as_ref())
    {
      return self.attach(endpoint).await;
    }

    if options.auto_connect {
      let user_data_dir = match &options.user_data_dir {
        Some(dir) => dir.clone(),
        None => chrome_user_data_dir(options.channel)?,
      };
      let endpoint = devtools_active_port_ws_url(&user_data_dir)?;
      return self.attach(&endpoint).await;
    }

    self.launch().await
  }

  async fn launch(&self) -> anyhow::Result<BrowserInstance> {
    let options = &self.options;
    let chrome_binary_path = match &options.chrome_binary_path {
      Some(path) => {
        if !path.is_file() {
          anyhow::bail!("chrome binary not found at {}", path.display());
        }
        path.clone()
      }
      None => chrome_binary_default(options.channel)?,
    };

    let (user_data_dir, ownership) = if options.isolated {
      let profile = tempfile::Builder::new()
        .prefix("chrome-devtools-mcp-")
        .tempdir()
        .context("create a temporary profile")?;
      let path = profile.path().to_path_buf();
      (path, Ownership::Isolated { _profile: profile })
    } else {
      let dir = match &options.user_data_dir {
        Some(dir) => dir.clone(),
        None => default_user_data_dir(options.channel)?,
      };
      std::fs::create_dir_all(&dir)
        .with_context(|| format!("create the profile folder {}", dir.display()))?;
      (dir, Ownership::Launched)
    };

    let mut config = BrowserConfig::builder()
      .chrome_executable(&chrome_binary_path)
      .user_data_dir(&user_data_dir)
      .viewport(None)
      .launch_timeout(LAUNCH_TIMEOUT)
      .request_timeout(PROTOCOL_TIMEOUT)
      .disable_default_args();

    config = if options.headless {
      config.new_headless_mode()
    } else {
      config.with_head()
    };

    if !options.accept_insecure_certs {
      config = config.respect_https_errors();
    }

    if running_as_root() {
      eprintln!("browser-mcp: running as root, so Chrome starts with --no-sandbox");
      config = config.no_sandbox();
    }

    let raw_args = launch_args(options);
    let args: Vec<(&str, Vec<&str>)> = raw_args.iter().map(|arg| split_arg(arg)).collect();
    config = config.args(args.iter().map(|(key, values)| (*key, values.as_slice())));

    let config = config
      .build()
      .map_err(anyhow::Error::msg)
      .context("build the chrome launch config")?;

    let (browser, handler) = Browser::launch(config)
      .await
      .map_err(|error| launch_error(error, &user_data_dir, options.headless))?;

    self
      .finish(
        BrowserInstance::new(browser, handler, ownership),
        options.viewport,
      )
      .await
  }

  async fn attach(
    &self,
    endpoint: &str,
  ) -> anyhow::Result<BrowserInstance> {
    let (browser, handler) = tokio::time::timeout(
      CONNECT_TIMEOUT,
      connect_with_retry(endpoint, self.options.accept_insecure_certs),
    )
    .await
    .with_context(|| format!("timed out connecting to {endpoint}"))??;

    self
      .finish(
        BrowserInstance::new(browser, handler, Ownership::Attached),
        None,
      )
      .await
  }

  // Applies what depends on a running browser. A browser that fails here is
  // closed and not returned, so nothing runs in it without the restrictions.
  async fn finish(
    &self,
    instance: BrowserInstance,
    viewport: Option<Viewport>,
  ) -> anyhow::Result<BrowserInstance> {
    let ws_url = instance.browser().await.websocket_address().clone();

    let applied = async {
      if self.options.accept_insecure_certs {
        instance
          .browser()
          .await
          .execute(
            chromiumoxide::cdp::browser_protocol::security::SetIgnoreCertificateErrorsParams::new(
              true,
            ),
          )
          .await
          .context("ignore certificate errors")?;
      }
      // Chrome opens on its own new tab page, which is not a page to test with. Until
      // Chrome commits it, that tab has an empty URL, and it is listed only once it has one.
      // Positional arguments are not possible here, so the tab is moved instead.
      if self.launches() {
        let page = instance.first_page().await?;
        if page
          .url()
          .await
          .context("read the first tab's URL")?
          .is_some_and(|url| url.is_empty() || url.starts_with("chrome:"))
        {
          page
            .goto("about:blank")
            .await
            .context("open about:blank in the first tab")?;
        }
      }
      if let Some(viewport) = viewport {
        instance.set_contents_size(viewport).await?;
      }
      if self.options.blocked_url_patterns.is_empty()
        && self.options.allowed_url_patterns.is_empty()
      {
        anyhow::Ok(None)
      } else {
        start_url_policy(
          &ws_url,
          &self.options.blocked_url_patterns,
          &self.options.allowed_url_patterns,
        )
        .await
        .map(Some)
      }
    }
    .await;

    match applied {
      Ok(url_policy) => Ok(instance.with_url_policy(url_policy)),
      Err(error) => {
        if let Err(close_error) = instance.close().await {
          eprintln!("browser-mcp: could not close the browser: {close_error:#}");
        }
        Err(error)
      }
    }
  }
}

async fn connect_with_retry(
  endpoint: &str,
  accept_insecure_certs: bool,
) -> anyhow::Result<(Browser, Handler)> {
  let mut attempt = 1;
  let mut delay = CONNECT_RETRY_DELAY;

  loop {
    match Browser::connect_with_config(endpoint, handler_config(accept_insecure_certs)).await {
      Ok(connected) => return Ok(connected),
      Err(error) if attempt < CONNECT_ATTEMPTS && is_transient(&error) => {
        tokio::time::sleep(delay).await;
        attempt += 1;
        delay *= 2;
      }
      Err(error) => {
        return Err(anyhow::Error::from(error))
          .with_context(|| format!("connect to Chrome at {endpoint}"));
      }
    }
  }
}

fn handler_config(accept_insecure_certs: bool) -> HandlerConfig {
  HandlerConfig {
    ignore_https_errors: accept_insecure_certs,
    request_timeout: PROTOCOL_TIMEOUT,
    ..HandlerConfig::default()
  }
}

// Chromiumoxide reports a refused or reset HTTP request for `/json/version` as
// NoResponse. A refused or reset connection is an io error somewhere in the
// chain of a websocket handshake failure.
fn is_transient(error: &CdpError) -> bool {
  if matches!(error, CdpError::NoResponse) {
    return true;
  }

  let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error);
  while let Some(current) = source {
    if let Some(io_error) = current.downcast_ref::<io::Error>() {
      return matches!(
        io_error.kind(),
        ErrorKind::ConnectionRefused | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
      );
    }
    source = current.source();
  }
  false
}

fn launch_error(
  error: CdpError,
  user_data_dir: &Path,
  headless: bool,
) -> anyhow::Error {
  let CdpError::LaunchExit(_, stderr) = &error else {
    return anyhow::Error::from(error).context("Chrome failed to start");
  };

  let output = String::from_utf8_lossy(stderr.as_slice());
  match launch_failure(&output, user_data_dir, headless) {
    Some(message) => anyhow::anyhow!(message),
    None => anyhow::Error::from(error).context("Chrome failed to start"),
  }
}

// Windows keeps a `lockfile` in a profile that another Chrome has open, and
// the other messages come from Chrome when it hands a launch over to that Chrome.
fn launch_failure(
  output: &str,
  user_data_dir: &Path,
  headless: bool,
) -> Option<String> {
  let locked = cfg!(windows) && user_data_dir.join("lockfile").exists();
  if locked
    || output.contains(PROFILE_IN_USE)
    || output.contains(PROFILE_IN_USE_OTHER_OS)
    || output.contains(OPENED_IN_EXISTING_SESSION)
  {
    return Some(format!(
      "The browser is already running for {}. Use --isolated to run multiple browser instances.",
      user_data_dir.display()
    ));
  }
  if !headless && output.contains(MISSING_DISPLAY) {
    return Some(
      "Chrome cannot show a window without a display. Start browser-mcp with --headless, set DISPLAY to a running X server, or run it under xvfb-run.".to_owned(),
    );
  }
  None
}

fn launch_args(options: &BrowserOptions) -> Vec<String> {
  let ignored = &options.ignore_default_chrome_args;
  let mut args: Vec<String> = DEFAULT_ARGS
    .into_iter()
    .filter(|arg| !ignored.iter().any(|ignored| ignored == *arg))
    .map(str::to_owned)
    .collect();

  args.extend(options.chrome_args.iter().cloned());
  if let Some(proxy_server) = &options.proxy_server {
    args.push(format!("--proxy-server={proxy_server}"));
  }
  args.push("--hide-crash-restore-bubble".to_owned());
  if options.headless {
    args.push("--screen-info={3840x2160}".to_owned());
  }
  args
}

fn split_arg(arg: &str) -> (&str, Vec<&str>) {
  let arg = arg.trim_start_matches('-');
  match arg.split_once('=') {
    Some((key, value)) => (key, vec![value]),
    None => (arg, Vec::new()),
  }
}

fn default_user_data_dir(channel: Channel) -> anyhow::Result<PathBuf> {
  let home = std::env::home_dir().context("find the home folder for the browser profile")?;
  Ok(profile_path(&home, channel))
}

fn profile_path(
  home: &Path,
  channel: Channel,
) -> PathBuf {
  home
    .join(".cache")
    .join("chrome-devtools-mcp")
    .join(profile_dir_name(channel))
}

fn profile_dir_name(channel: Channel) -> String {
  match channel {
    Channel::Stable => "chrome-profile".to_owned(),
    channel => format!("chrome-profile-{}", channel.name()),
  }
}

#[cfg(target_os = "linux")]
fn running_as_root() -> bool {
  use std::os::unix::fs::MetadataExt as _;

  std::fs::metadata("/proc/self").is_ok_and(|metadata| is_root_uid(metadata.uid()))
}

#[cfg(not(target_os = "linux"))]
fn running_as_root() -> bool {
  false
}

#[cfg(target_os = "linux")]
fn is_root_uid(uid: u32) -> bool {
  uid == 0
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
  use std::io;
  use std::io::ErrorKind;
  use std::path::Path;

  use chromiumoxide::error::CdpError;

  use super::BrowserOptions;
  use super::Channel;
  use super::handler_config;
  use super::is_transient;
  use super::launch_args;
  use super::launch_failure;
  use super::profile_path;

  #[test]
  fn profile_folder_has_the_channel_suffix_unless_stable() {
    let home = Path::new("/home/user");

    assert_eq!(
      profile_path(home, Channel::Stable),
      Path::new("/home/user/.cache/chrome-devtools-mcp/chrome-profile")
    );
    assert_eq!(
      profile_path(home, Channel::Beta),
      Path::new("/home/user/.cache/chrome-devtools-mcp/chrome-profile-beta")
    );
    assert_eq!(
      profile_path(home, Channel::Canary),
      Path::new("/home/user/.cache/chrome-devtools-mcp/chrome-profile-canary")
    );
  }

  #[cfg(target_os = "linux")]
  #[test]
  fn only_uid_zero_is_root() {
    assert!(super::is_root_uid(0));
    assert!(!super::is_root_uid(65534));
  }

  #[test]
  fn handler_accepts_insecure_certs_only_when_asked() {
    assert!(handler_config(true).ignore_https_errors);
    assert!(!handler_config(false).ignore_https_errors);
  }

  #[test]
  fn refused_and_reset_connections_are_transient() {
    assert!(is_transient(&CdpError::NoResponse));
    for kind in [
      ErrorKind::ConnectionRefused,
      ErrorKind::ConnectionReset,
      ErrorKind::BrokenPipe,
    ] {
      assert!(is_transient(&CdpError::Io(io::Error::from(kind))));
    }
    assert!(!is_transient(&CdpError::Io(io::Error::from(
      ErrorKind::PermissionDenied
    ))));
    assert!(!is_transient(&CdpError::msg("protocol error")));
  }

  #[test]
  fn launch_failures_are_explained() {
    let dir = Path::new("/home/user/.cache/chrome-devtools-mcp/chrome-profile");

    for output in [
      "Failed to create a ProcessSingleton for your profile directory",
      "The profile appears to be in use by another Chromium process",
      "Opening in existing browser session.",
    ] {
      let message = launch_failure(output, dir, false).unwrap();
      assert!(message.contains("already running for"), "{output}");
      assert!(message.contains("--isolated"), "{output}");
    }

    let display = launch_failure("Missing X server or $DISPLAY", dir, false).unwrap();
    assert!(display.contains("--headless"));
    assert!(launch_failure("Missing X server or $DISPLAY", dir, true).is_none());

    assert!(launch_failure("something else", dir, false).is_none());
  }

  #[test]
  fn launch_args_drop_ignored_defaults_and_keep_the_rest() {
    let options = BrowserOptions {
      ignore_default_chrome_args: vec!["--disable-sync".to_owned()],
      chrome_args: vec!["--disable-gpu".to_owned()],
      proxy_server: Some("http://proxy.test:3128".to_owned()),
      ..BrowserOptions::default()
    };

    let args = launch_args(&options);

    assert!(!args.iter().any(|arg| arg == "--disable-sync"));
    assert!(args.iter().any(|arg| arg == "--disable-gpu"));
    assert!(
      args
        .iter()
        .any(|arg| arg == "--proxy-server=http://proxy.test:3128")
    );
    assert!(args.iter().any(|arg| arg == "--hide-crash-restore-bubble"));
    assert!(!args.iter().any(|arg| arg.starts_with("--screen-info")));
  }

  #[test]
  fn headless_launch_sets_the_screen_size() {
    let options = BrowserOptions {
      headless: true,
      ..BrowserOptions::default()
    };

    assert!(
      launch_args(&options)
        .iter()
        .any(|arg| arg == "--screen-info={3840x2160}")
    );
  }
}
