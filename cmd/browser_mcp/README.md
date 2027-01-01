# browser-mcp

An MCP server that lets agents drive Chrome and Chromium-based browsers. It is a port of [chrome-devtools-mcp](https://github.com/ChromeDevTools/chrome-devtools-mcp) to Rust, with no runtime dependencies other than the browser.

## Usage

```bash
# Launch Chrome with the default profile
browser-mcp stdio

# Launch headless, in a temporary profile that is removed on exit
browser-mcp stdio --headless --isolated

# Use a specific Chrome binary, or a channel
browser-mcp stdio --chrome-binary-path /usr/bin/chromium
browser-mcp stdio --channel beta

# Attach to your running Chrome instead of launching one
browser-mcp stdio --auto-connect

# Attach to a browser started with --remote-debugging-port=9222
browser-mcp stdio --browser-url http://127.0.0.1:9222
browser-mcp stdio --ws-endpoint ws://127.0.0.1:9222/devtools/browser/<id>

# Block one site
browser-mcp stdio --blocked-url-pattern '*://ads.example.com/*'
```

Run `browser-mcp stdio --help` for every option. Options that have an upstream name also accept it in camelCase, such as `--browserUrl` or `--autoConnect`.

### Options

| Option | Purpose |
|---|---|
| `--headless` | Run without a window. |
| `--channel stable\|beta\|dev\|canary` | Chrome channel to launch, or whose running profile to attach to. |
| `--chrome-binary-path`, `-e` | Custom Chrome executable. `CHROME_BINARY_PATH` is used when neither this nor `--channel` is given. |
| `--isolated` | Temporary profile, removed when the browser closes. |
| `--user-data-dir <path>` | Profile folder to launch with. |
| `--viewport <W>x<H>` | Size of the first page, such as `1280x720`. |
| `--proxy-server <url>` | Passed to Chrome as `--proxy-server`. |
| `--accept-insecure-certs` | Accept self-signed and expired certificates. Off by default. |
| `--chrome-arg <arg>` | Extra Chrome argument. Repeatable. |
| `--ignore-default-chrome-arg <arg>` | Default Chrome argument to leave out, such as `--disable-sync`. Repeatable. Chromiumoxide adds `--disable-extensions`, `--remote-debugging-port` and `--user-data-dir` itself, and `--hide-scrollbars` and `--mute-audio` when headless; these cannot be left out. |
| `--auto-connect` | Attach to the Chrome you already have open, signing in with its profile. |
| `--browser-url <http-url>`, `-u` | Attach to a running Chrome at an `http://` or `https://` address. |
| `--ws-endpoint <ws-url>`, `-w` | Attach to a running Chrome at a `ws://` or `wss://` endpoint. |
| `--blocked-url-pattern <pattern>` | Block requests to URLs that match a Chrome URLPattern, such as `*://example.com/*`. Repeatable. |
| `--allowed-url-pattern <pattern>` | Allow only URLs that match a Chrome URLPattern. Repeatable. Cannot be combined with `--blocked-url-pattern`. |

Options that choose where the browser comes from conflict with each other: `--channel`, `--chrome-binary-path`, `--browser-url` and `--ws-endpoint` exclude one another, `--user-data-dir` excludes `--browser-url`, `--ws-endpoint` and `--isolated`, and `--auto-connect` excludes `--isolated` and `--chrome-binary-path`.

`--ws-headers` is not supported. The Rust client used here can only connect to a plain WebSocket URL, so headers such as `Authorization` cannot be sent. Put a proxy that adds the header in front of the endpoint instead.

## Profiles

A launched browser uses `~/.cache/chrome-devtools-mcp/chrome-profile`, the same folder as upstream, so logins carry over. Beta, dev and canary use `chrome-profile-beta`, `chrome-profile-dev` and `chrome-profile-canary`. Two servers cannot use the same profile at once. The second one fails with a message that asks for `--isolated`.

`--isolated` gives each server its own temporary profile. `--user-data-dir` uses the folder you name.

A launched browser is closed when the server exits, so cookies and logins are saved. An attached browser is left running.

## Sandbox

Chrome's sandbox is on. Running as root on Linux turns it off with `--no-sandbox`, because Chrome refuses to start as root otherwise, and the server logs that it did.

## Connecting

`--auto-connect` reads the `DevToolsActivePort` file in your Chrome profile. Start Chrome at least once and enable the remote debugging server at `chrome://inspect/#remote-debugging`.

`--browser-url` and `--ws-endpoint` connect to a browser started with `--remote-debugging-port`. A refused or reset connection is retried, with delays of 250 ms and then 500 ms, and connecting gives up after 60 seconds.

## URL restrictions

`--blocked-url-pattern` and `--allowed-url-pattern` take Chrome URLPattern syntax, such as `*://example.com/*`, and are passed to Chrome unchanged. Chrome checks each pattern when the browser starts. A pattern that does not parse, or that has regexp groups `(...)`, stops the start with an error that names the pattern. Escape a literal parenthesis as `\(`.

The restrictions are network rules set on every tab, so they cover pages, popups, iframes, workers and WebSocket connections. Top-level page loads are held until their rules are in place, so a new page cannot send a request before its rules exist. A blocked request fails.

## Lazy startup

Starting the server does not start Chrome. The browser is launched, or attached to, on the first tool call that needs it, and that instance is then reused for the life of the process. A session that never calls a tool never opens a browser, and the first tool call pays the startup cost once.

If the browser stops, for example when Chrome is killed, the next tool call starts a new one. Its first response says the browser was restarted and that earlier page ids and uids are gone. Page tools called before that return an error saying the browser has stopped.

Call `list_pages` to see the tabs that are already open, or `new_page` to open one. The other page-scoped tools address a page by the id that either returns.
`select_page` marks a page as selected, which `list_pages` reports, and can bring
its tab to the front. Chrome's internal pages (`chrome://`, `chrome-untrusted://`,
`chrome-extension://` and `devtools://`) are not listed, except the new tab and
`chrome://inspect`.

## Tool calls

Calls that change the browser run one at a time; calls on different pages can
run together, while `handle_dialog` runs without waiting. A tool failure or an
argument validation error is returned as a tool result with `isError: true`,
including the error message and one `Cause:` line per underlying cause. Only an
unknown tool is a protocol error. Tool listings include a title and a
`readOnlyHint` annotation for each tool.

While a JavaScript dialog is open, most tools on that page fail at once and
name the dialog; call `handle_dialog` to clear it. `handle_dialog`, `list_pages`,
the console and network lists still work. Tools that return a snapshot leave it
out until the dialog is cleared.

Page errors raised during a call are listed at the end of its response under
`## Console errors during this call`, at most 10 messages. The first response
after the browser has restarted says so.
