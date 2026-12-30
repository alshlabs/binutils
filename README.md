# Portobello 🍄‍🟫

Portable installs of AI coding tools, one small binary per tool.

- One native executable per harness, which updates itself.
- Each harness gets its own Node.js when it needs one, so `nvm`, `fnm` or a broken `corepack` can't take it away.
- Everything lives in one folder. Delete it to uninstall.

## Install

Each binary has its own [releases](https://github.com/alshlabs/portobello/releases), tagged `<name>-v<version>`, and a `<name>-latest` release that always holds the newest one. To install `pi-subagent-mcp`, replace `dsh` with its name.

_**MacOS Users**: MacOS uses ancient CLI utils. You need to manually update them to the modern GNU coreutils. Get modern ones via [brew](https://formulae.brew.sh/formula/coreutils) or use [uutils/coreutils](https://github.com/uutils/coreutils)._

_**Windows Users**: I recommend installing [MSYS2](https://www.msys2.org/), installing zsh, omzsh and [uutils/coreutils](https://github.com/uutils/coreutils). WSL2 is also alright if you're happy with the VM workflow that comes with it._

```bash
mkdir -p "$HOME/.local/portobello"

# Linux AMD64
curl -L --url https://github.com/alshlabs/portobello/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# Linux ARM64
curl -L --url https://github.com/alshlabs/portobello/releases/download/dsh-latest/dsh-linux-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# MacOS ARM64
curl -L --url https://github.com/alshlabs/portobello/releases/download/dsh-latest/dsh-macos-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# If not already, add local/bin to PATH
export PATH="$HOME/.local/bin:$PATH"

# Link dsh there
ln -sr "$HOME/.local/portobello/dsh" "$HOME/.local/bin/dsh"

# Then call it directly
dsh
```

## Update and Uninstall

Each binary updates its own harness, and itself:

| Binary | Update the harness | Update the binary |
| --- | --- | --- |
| `dsh` | `dsh portable update` | `dsh portable self-update` |
| `pi-subagent-mcp` | | `pi-subagent-mcp self-update` |

`self-update --check` only reports whether an update is available.

To uninstall, delete the binaries and `$PORTOBELLO_HOME` (by default `.portobello` next to the binaries).

Windows, multi-user and uninstall: [`.docs/install`](.docs/install/README.md).

## Harnesses

| Command    | Harness                                                               | Bundled tools       | Docs                             |
| ---------- | --------------------------------------------------------------------- | ------------------- | -------------------------------- |
| `dsh`      | [DeepSeek Harness](https://www.npmjs.com/package/@deepseek-ai/dsh)     | Node.js, npm, pnpm  | [`.docs/dsh`](.docs/dsh/README.md) |

## Pi subagent MCP

`pi-subagent-mcp` runs an MCP server over stdio that exposes three tools to other agents: `run` delegates a task to `pi` and returns its final answer and session ID, `list_sessions` returns the 20 most recently used sessions newest first with seconds since each was last used, and `list_models` lists the models `pi` can use with the thinking levels each supports. Pass `session_id` to `run` to continue a session with its context kept; its `cwd`, `model` and `read_only` settings are fixed when the session is created. `thinking` sets the thinking level and can change on every run (`off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`; `pi` uses the nearest level the model supports). Without it, a new session uses `pi`'s own setting and a continued one the level it last used. Progress is written to MCP progress notifications and to a log under `PI_RUN_DIR` (default `~/.cache/pi-run`). Sessions live under `PI_RUN_DIR/sessions/<id>/`. A new session whose first run saves no conversation is removed; other sessions are never deleted automatically. `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`). Log times are UTC.

All tools use the `pi` binary in the same folder as `pi-subagent-mcp`, whether or not `pi` is on `PATH`. It must be Portobello's `pi` wrapper, which is no longer built here: use the one in the [0.0.17 release](https://github.com/alshlabs/portobello/releases/tag/0.0.17). Cancelling a call or closing the server's stdin stops the `pi` it started.

```bash
pi-subagent-mcp
```
