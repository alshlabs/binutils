# Binutils

Portable installs of AI coding tools, and small command line tools.

- One native executable per tool, which updates itself (except `dsh`, `claude` and `pi`).
- Each harness ships with its own Node.js when it needs one, so `nvm`, `fnm` or a broken `corepack` can't take it away.
- Everything lives in one folder. Delete it to uninstall.

## Install

Each binary has its own [releases](https://github.com/alshlabs/binutils/releases), tagged `<name>-v<version>`, and a `<name>-latest` release that always holds the newest one. The steps below install `dsh`, which has a folder of its own; for `claude` or `pi`, replace `dsh` with that name in them. Every other tool is a single binary: extract it straight into `$HOME/.local/portobello`.

_**MacOS Users**: MacOS uses ancient CLI utils. You need to manually update them to the modern GNU coreutils. Get modern ones via [brew](https://formulae.brew.sh/formula/coreutils) or use [uutils/coreutils](https://github.com/uutils/coreutils)._

_**Windows Users**: I recommend installing [MSYS2](https://www.msys2.org/), installing zsh, omzsh and [uutils/coreutils](https://github.com/uutils/coreutils). WSL2 is also alright if you're happy with the VM workflow that comes with it._

```bash
# Also removes an older version
rm -rf "$HOME/.local/portobello/dsh" && mkdir -p "$HOME/.local/portobello/dsh" "$HOME/.local/bin"

# Linux AMD64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | tar -xzf - -C "$HOME/.local/portobello/dsh"

# Linux ARM64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-arm64.tar.gz | tar -xzf - -C "$HOME/.local/portobello/dsh"

# MacOS ARM64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-macos-arm64.tar.gz | tar -xzf - -C "$HOME/.local/portobello/dsh"

# If not already, add local/bin to PATH
export PATH="$HOME/.local/bin:$PATH"

# Link dsh there
ln -sf "$HOME/.local/portobello/dsh/bin/dsh" "$HOME/.local/bin/dsh"

# Then call it directly
dsh
```

## Update and Uninstall

To update `dsh`, `claude` or `pi`, and what they ship with, run the install steps again. Every other binary updates itself with `<name> self-update`; `self-update --check` only reports whether an update is available. If a package manager installed it, `self-update` prints the command to run instead.

To uninstall, delete `$HOME/.local/portobello`, and the links to it in `$HOME/.local/bin`.

Windows, multi-user and uninstall: [`.docs/install`](.docs/install/README.md).

## Harnesses

| Command    | Harness                                                               | Bundled tools       | Docs                             |
| ---------- | --------------------------------------------------------------------- | ------------------- | -------------------------------- |
| `dsh`      | [DeepSeek Harness](https://www.npmjs.com/package/@deepseek-ai/dsh)     | Node.js, npm, pnpm  | [`cmd/dsh`](cmd/dsh/README.md) |
| `claude`   | [Claude Code](https://code.claude.com/docs)                            |                     | [`cmd/claude`](cmd/claude/README.md) |
| `pi`       | [Pi](https://pi.dev)                                                   |                     | [`cmd/pi`](cmd/pi/README.md) |

## Tools

| Command | What it does | Docs |
| --- | --- | --- |
| `acp-subagent-mcp` | MCP server that delegates tasks to any ACP agent | [`cmd/acp_subagent_mcp`](cmd/acp_subagent_mcp/README.md) |
| `browser-mcp` | MCP server that drives Chrome and Chromium browsers | [`cmd/browser_mcp`](cmd/browser_mcp/README.md) |
| `cargo-xfmt` | Runs `cargo fmt` with unstable options on stable Rust | [`cmd/cargo_xfmt`](cmd/cargo_xfmt/README.md) |
| `flatdir` | Moves every file in a folder tree to its top level | [`cmd/flatdir`](cmd/flatdir/README.md) |
| `git-ai` | Writes commit messages and pull requests with a model | [`cmd/git_ai`](cmd/git_ai/README.md) |
| `pi-subagent-mcp` | MCP server that delegates tasks to `pi` | [`cmd/pi_subagent_mcp`](cmd/pi_subagent_mcp/README.md) |
| `procplot` | Records a command's resource usage as CSV | [`cmd/procplot`](cmd/procplot/README.md) |
| `rrm` | Finds and removes files and folders by name | [`cmd/rrm`](cmd/rrm/README.md) |
| `sail-proxy-rs` | OpenAI Chat Completions proxy for Sail Research | [`cmd/sail_proxy_rs`](cmd/sail_proxy_rs/README.md) |
| `vacpack` | Compresses and extracts `.tar.gz`, `.tar.xz` and `.zip` | [`cmd/vacpack`](cmd/vacpack/README.md) |

`cargo-xfmt`, `procplot` and `sail-proxy-rs` are licensed under the GPL-3.0, each with a `LICENSE` in its folder. Everything else is MIT, except the tools that `dsh`, `claude` and `pi` ship, which have their own licenses.
