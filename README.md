# Portobello 🍄‍🟫

Portable installs of AI coding tools, one small binary per tool.

- One native executable per harness, which updates itself.
- Native harnesses are downloaded straight from their publishers, checksum-verified, and kept out of your global install folders.
- Each harness gets its own Node.js when it needs one, so `nvm`, `fnm` or a broken `corepack` can't take it away.
- Everything lives in one folder. Delete it to uninstall.

## Install

> **Note:** the repository now builds one binary per command, but the published releases still contain the single `portobello` binary. The steps below apply to those releases until the release workflow is updated. To use the new binaries, build from source and keep them in one folder: `cargo build --release`.

_**MacOS Users**: MacOS uses ancient CLI utils. You need to manually update them to the modern GNU coreutils. Get modern ones via [brew](https://formulae.brew.sh/formula/coreutils) or use [uutils/coreutils](https://github.com/uutils/coreutils)._

_**Windows Users**: I recommend installing [MSYS2](https://www.msys2.org/), installing zsh, omzsh and [uutils/coreutils](https://github.com/uutils/coreutils). WSL2 is also alright if you're happy with the VM workflow that comes with it._

```bash
mkdir -p "$HOME/.local/portobello"

# Linux AMD64
curl -L --url https://github.com/alshlabs/portobello/releases/latest/download/portobello-linux-amd64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# Linux ARM64
curl -L --url https://github.com/alshlabs/portobello/releases/latest/download/portobello-linux-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# MacOS ARM64
curl -L --url https://github.com/alshlabs/portobello/releases/latest/download/portobello-macos-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# If not already, add local/bin to PATH
export PATH="$HOME/.local/bin:$PATH"

# Link portobello there
ln -sr "$HOME/.local/portobello/portobello" "$HOME/.local/bin/portobello"

# Link the tools you use by name
ln -sr "$HOME/.local/bin/portobello" "$HOME/.local/bin/pi"
ln -sr "$HOME/.local/bin/portobello" "$HOME/.local/bin/dsh"
ln -sr "$HOME/.local/bin/portobello" "$HOME/.local/bin/opencode"
ln -sr "$HOME/.local/bin/portobello" "$HOME/.local/bin/claude"
ln -sr "$HOME/.local/bin/portobello" "$HOME/.local/bin/chrome-devtools-mcp"

# Then call them directly
pi
dsh
opencode
claude
chrome-devtools-mcp
```

## Update and Uninstall

Each binary updates its own harness, and itself:

| Binary | Update the harness | Update the binary |
| --- | --- | --- |
| `pi` | `pi update` | `pi self-update` |
| `dsh` | `dsh portable update` | `dsh portable self-update` |
| `claude` | `claude update` | `claude self-update` |
| `opencode` | `opencode update` | `opencode self-update` |
| `chrome-devtools-mcp` | `chrome-devtools-mcp update` | `chrome-devtools-mcp self-update` |
| `pi-subagent-mcp` | | `pi-subagent-mcp self-update` |

`self-update --check` only reports whether an update is available. `self-update` doesn't work until releases are published per binary.

To uninstall, delete the binaries and `$PORTOBELLO_HOME` (by default `.portobello` next to the binaries).

Windows, multi-user and uninstall: [`.docs/install`](.docs/install/README.md).

## Harnesses

| Command    | Harness                                                               | Bundled tools       | Docs                             |
| ---------- | --------------------------------------------------------------------- | ------------------- | -------------------------------- |
| `pi`       | [Pi](https://www.npmjs.com/package/@earendil-works/pi-coding-agent)    | Node.js, npm        | [`.docs/pi`](.docs/pi/README.md) |
| `dsh`      | [DeepSeek Harness](https://www.npmjs.com/package/@deepseek-ai/dsh)     | Node.js, npm, pnpm  | [`.docs/dsh`](.docs/dsh/README.md) |
| `claude`   | [Claude Code](https://github.com/anthropics/claude-code)               | none (native)       | [`.docs/claude`](.docs/claude/README.md) |
| `opencode` | [opencode](https://github.com/anomalyco/opencode)                      | none (native)       | [`.docs/opencode`](.docs/opencode/README.md) |
| `chrome-devtools-mcp` | [chrome-devtools-mcp](https://www.npmjs.com/package/chrome-devtools-mcp) | Node.js, npm | [`.docs/chrome-devtools-mcp`](.docs/chrome-devtools-mcp/README.md) |

## Pi subagent MCP

`pi-subagent-mcp` runs an MCP server over stdio that exposes three tools to other agents: `run` delegates a task to `pi` and returns its final answer and session ID, `list_sessions` returns the 20 most recently used sessions newest first with seconds since each was last used, and `list_models` lists the models `pi` can use with the thinking levels each supports. Pass `session_id` to `run` to continue a session with its context kept; its `cwd`, `model` and `read_only` settings are fixed when the session is created. `thinking` sets the thinking level and can change on every run (`off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`; `pi` uses the nearest level the model supports). Without it, a new session uses `pi`'s own setting and a continued one the level it last used. Progress is written to MCP progress notifications and to a log under `PI_RUN_DIR` (default `~/.cache/pi-run`). Sessions live under `PI_RUN_DIR/sessions/<id>/`. A new session whose first run saves no conversation is removed; other sessions are never deleted automatically. `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`). Log times are UTC.

All tools use the `pi` binary in the same folder as `pi-subagent-mcp`, whether or not `pi` is on `PATH`; it installs Pi on first use. Cancelling a call or closing the server's stdin stops the `pi` it started.

```bash
pi-subagent-mcp
```
