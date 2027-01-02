# Binutils

Portable installs of AI coding tools, and small command line tools.

- Install with `apt`, `dnf`, `brew` or `scoop`, or as a single binary that updates itself (except `dsh`, `claude` and `pi`).
- Each harness ships with its own Node.js when it needs one, so `nvm`, `fnm` or a broken `corepack` can't take it away.

## Install

Use a package manager for most tools. `dsh`, `acp-subagent-mcp` and `browser-mcp` aren't packaged yet, so use the [direct binary install](#direct-binary-install) for those.

### Package Managers

Packages come from [alshdavid/packages](https://github.com/alshdavid/packages), and have the same names as the commands, except `claude`, which is `claude-code`. The examples install `git-ai`.

#### Debian / Ubuntu

```bash
sudo install -d -m 0755 /etc/apt/keyrings
curl -fsSL https://alshdavid.github.io/packages/alshdavid.asc | sudo tee /etc/apt/keyrings/alshdavid.asc >/dev/null
echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/alshdavid.asc] mirror+https://alshdavid.github.io/packages/apt/mirrors.txt apt/" \
  | sudo tee /etc/apt/sources.list.d/alshdavid.list
sudo apt update

# To install
sudo apt install git-ai
```

#### Fedora / Amazon Linux 2023

```bash
sudo curl -fsSL -o /etc/yum.repos.d/alshdavid.repo https://alshdavid.github.io/packages/alshdavid.repo

# To install
sudo dnf install git-ai
```

#### macOS (Apple Silicon)

```bash
brew tap alshdavid/packages https://github.com/alshdavid/packages
brew trust alshdavid/packages

# To install
brew install alshdavid/packages/git-ai
```

#### Windows

Needs [Scoop](https://scoop.sh) and Git (`scoop install git`).

```powershell
scoop bucket add alshdavid https://github.com/alshdavid/packages

# To install
scoop install alshdavid/git-ai
```

Use the full name with `brew` and `scoop`, as they may have their own package of the same name. If a tool reports that `VCRUNTIME140.dll` is missing, install the Visual C++ runtime for [AMD64](https://aka.ms/vc14/vc_redist.x64.exe) or [ARM64](https://aka.ms/vc14/vc_redist.arm64.exe).

### Direct Binary Install

Every tool except `dsh`, `claude` and `pi` is a single binary that updates itself. Extract it into any folder on your `PATH` that you can write to:

```bash
# Linux and macOS
mkdir -p "$HOME/.local/bin"
curl -fL https://github.com/alshlabs/binutils/releases/download/git-ai-latest/git-ai-linux-amd64.tar.gz | tar -xzf - -C "$HOME/.local/bin"

# If not already, add it to PATH in your ~/.bashrc or ~/.zshrc
export PATH="$HOME/.local/bin:$PATH"

# To update
git-ai self-update
```

Files are named `<name>-<os>-<arch>.tar.gz`, for `linux-amd64`, `linux-arm64`, `macos-arm64`, `windows-amd64` and `windows-arm64`. See [all releases](https://github.com/alshlabs/binutils/releases).

`dsh`, `claude` and `pi` are more than one file, and each needs a folder of its own. See [`.docs/install`](.docs/install/README.md) for the steps, including Windows and multi-user installs.

## Update and Uninstall

| Installed with | Update | Uninstall |
| --- | --- | --- |
| `apt` | `sudo apt update && sudo apt install --only-upgrade <name>` | `sudo apt remove <name>` |
| `dnf` | `sudo dnf upgrade <name>` | `sudo dnf remove <name>` |
| `brew` | `brew upgrade alshdavid/packages/<name>` | `brew uninstall <name>` |
| `scoop` | `scoop update <name>` | `scoop uninstall <name>` |
| Direct, single binary | `<name> self-update` | Delete the binary |
| Direct, `dsh`, `claude` or `pi` | Run the [install steps](.docs/install/README.md) again | Delete its folder, and any link to it |

`self-update --check` only reports whether an update is available. If a package manager installed the tool, `self-update` prints the command to run instead.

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
| `bento` | HTTP server with a "Hello World" page | [`cmd/bento`](cmd/bento/README.md) |
| `browser-mcp` | MCP server that drives Chrome and Chromium browsers | [`cmd/browser_mcp`](cmd/browser_mcp/README.md) |
| `cargo-xfmt` | Runs `cargo fmt` with unstable options on stable Rust | [`cmd/cargo_xfmt`](cmd/cargo_xfmt/README.md) |
| `flatdir` | Moves every file in a folder tree to its top level | [`cmd/flatdir`](cmd/flatdir/README.md) |
| `git-ai` | Writes commit messages and pull requests with a model | [`cmd/git_ai`](cmd/git_ai/README.md) |
| `procplot` | Records a command's resource usage as CSV | [`cmd/procplot`](cmd/procplot/README.md) |
| `rrm` | Finds and removes files and folders by name | [`cmd/rrm`](cmd/rrm/README.md) |
| `sail-proxy-rs` | OpenAI Chat Completions proxy for Sail Research | [`cmd/sail_proxy_rs`](cmd/sail_proxy_rs/README.md) |
| `vacpack` | Compresses and extracts `.tar.gz`, `.tar.xz` and `.zip` | [`cmd/vacpack`](cmd/vacpack/README.md) |

`cargo-xfmt`, `procplot` and `sail-proxy-rs` are licensed under the GPL-3.0, each with a `LICENSE` in its folder. Everything else is MIT, except the tools that `dsh`, `claude` and `pi` ship, which have their own licenses.
