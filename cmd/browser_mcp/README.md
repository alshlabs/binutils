# browser-mcp

An MCP server that lets agents drive Chrome and Chromium-based browsers. It is a port of [chrome-devtools-mcp](https://github.com/ChromeDevTools/chrome-devtools-mcp) to Rust, with no runtime dependencies other than the browser.

## Usage

```bash
# Launch a new Chrome instance (default)
browser-mcp stdio

# Launch headless
browser-mcp stdio --headless

# Use a specific Chrome binary
browser-mcp stdio --chrome-binary-path /usr/bin/chromium

# Attach to your running Chrome instead of launching one
browser-mcp stdio --auto-connect
```

`--auto-connect` (alias `--autoConnect`) attaches to the Chrome you already have
open, signing in with your existing profile. Start Chrome at least once and
enable the remote debugging server at `chrome://inspect/#remote-debugging`; the
port Chrome writes to its profile's `DevToolsActivePort` file is what the flag
connects to. Chrome is left running when the server exits.

Launched browsers share one profile folder, so only one `browser-mcp` can launch a browser at a time. They run without the Chrome sandbox.

## Lazy startup

Starting the server does not start Chrome. The browser is launched, or attached
to, on the first tool call that needs it, and that instance is then reused for
the life of the process. A session that never calls a tool never opens a browser,
and the first tool call pays the startup cost once.

Call `list_pages` to see the tabs that are already open, or `new_page` to open
one. The other page-scoped tools address a page by the id that either returns.
`select_page` marks a page as selected, which `list_pages` reports, and can bring
its tab to the front. Chrome's internal pages (`chrome://`, `chrome-untrusted://`,
`chrome-extension://` and `devtools://`) are not listed, except the new tab and
`chrome://inspect`.
