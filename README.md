# Binutils

Portable installs of AI coding tools, and small command line tools, one binary each.

- One native executable per tool, which updates itself.
- Each harness gets its own Node.js when it needs one, so `nvm`, `fnm` or a broken `corepack` can't take it away.
- Everything lives in one folder. Delete it to uninstall.

## Install

Each binary has its own [releases](https://github.com/alshlabs/binutils/releases), tagged `<name>-v<version>`, and a `<name>-latest` release that always holds the newest one. To install another tool, replace `dsh` with its name.

_**MacOS Users**: MacOS uses ancient CLI utils. You need to manually update them to the modern GNU coreutils. Get modern ones via [brew](https://formulae.brew.sh/formula/coreutils) or use [uutils/coreutils](https://github.com/uutils/coreutils)._

_**Windows Users**: I recommend installing [MSYS2](https://www.msys2.org/), installing zsh, omzsh and [uutils/coreutils](https://github.com/uutils/coreutils). WSL2 is also alright if you're happy with the VM workflow that comes with it._

```bash
mkdir -p "$HOME/.local/portobello"

# Linux AMD64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# Linux ARM64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# MacOS ARM64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-macos-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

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
| Every other binary | | `<name> self-update` |

`self-update --check` only reports whether an update is available.

To uninstall, delete the binaries and `$PORTOBELLO_HOME` (by default `.portobello` next to the binaries).

Windows, multi-user and uninstall: [`.docs/install`](.docs/install/README.md).

## Harnesses

| Command    | Harness                                                               | Bundled tools       | Docs                             |
| ---------- | --------------------------------------------------------------------- | ------------------- | -------------------------------- |
| `dsh`      | [DeepSeek Harness](https://www.npmjs.com/package/@deepseek-ai/dsh)     | Node.js, npm, pnpm  | [`.docs/dsh`](.docs/dsh/README.md) |

## Pi subagent MCP

`pi-subagent-mcp` runs an MCP server over stdio that exposes three tools to other agents: `run` delegates a task to `pi` and returns its final answer and session ID, `list_sessions` returns the 20 most recently used sessions newest first with seconds since each was last used, and `list_models` lists the models `pi` can use with the thinking levels each supports. Pass `session_id` to `run` to continue a session with its context kept; its `cwd`, `model` and `read_only` settings are fixed when the session is created. `thinking` sets the thinking level and can change on every run (`off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`; `pi` uses the nearest level the model supports). Without it, a new session uses `pi`'s own setting and a continued one the level it last used. Progress is written to MCP progress notifications and to a log under `PI_RUN_DIR` (default `~/.cache/pi-run`). Sessions live under `PI_RUN_DIR/sessions/<id>/`. A new session whose first run saves no conversation is removed; other sessions are never deleted automatically. `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`). Log times are UTC.

All tools use the `pi` binary in the same folder as `pi-subagent-mcp`, whether or not `pi` is on `PATH`. It must be the `pi` wrapper, which is no longer built here: use the one in the [0.0.17 release](https://github.com/alshlabs/binutils/releases/tag/0.0.17). Cancelling a call or closing the server's stdin stops the `pi` it started.

```bash
pi-subagent-mcp
```

## Tools

| Command | What it does | Docs |
| --- | --- | --- |
| `browser-mcp` | MCP server that drives Chrome and Chromium browsers | [`.docs/browser-mcp`](.docs/browser-mcp/README.md) |
| `cargo-xfmt` | Runs `cargo fmt` with unstable options on stable Rust | [`.docs/cargo-xfmt`](.docs/cargo-xfmt/README.md) |
| `flatdir` | Moves every file in a folder tree to its top level | [below](#flatdir) |
| `git-ai` | Writes commit messages and pull requests with a model | [`.docs/git-ai`](.docs/git-ai/README.md) |
| `procplot` | Records a command's resource usage as CSV | [below](#procplot) |
| `rrm` | Finds and removes files and folders by name | [below](#rrm) |
| `sail-proxy-rs` | OpenAI Chat Completions proxy for Sail Research | [`.docs/sail-proxy-rs`](.docs/sail-proxy-rs/README.md) |
| `vacpack` | Compresses and extracts `.tar.gz`, `.tar.xz` and `.zip` | [below](#vacpack) |

`cargo-xfmt`, `procplot` and `sail-proxy-rs` are licensed under the GPL-3.0, each with a `LICENSE` in its folder. Everything else is MIT.

### flatdir

Moves every file below a folder to its top level, then deletes the subfolders. It lists the changes and asks first (`-y` skips the question), and changes nothing if two files would get the same name. Names are slugified (`My File.txt` becomes `my-file.txt`) unless `--no-slugify` is given.

```bash
flatdir ./photos
```

### procplot

Runs a command and records its CPU, memory and disk usage over time in `procplot.csv`, or the file given with `--report`. An existing report is only replaced with `--override-report`. See `procplot exec --help` for the interval, units and columns.

```bash
procplot exec --report build.csv -- cargo build
```

### rrm

Searches a folder for files and folders by name, lists them, and deletes them after asking (`--force` skips the question). `-f` matches both, `-F` only files, `-D` only folders, and `-e` excludes a name.

```bash
rrm -f node_modules -f .DS_Store ~/Development
```

### vacpack

Compresses a folder, or extracts an archive, in the format given by the file extension. `compress-tar-gz`, `extract-zip` and so on set the format, which extracting from stdin needs. `--strip-components` drops leading folders and `--path` extracts only one file or folder.

```bash
vacpack compress ./dist --output dist.tar.xz
vacpack extract dist.tar.xz --output ./out
curl -L https://example.com/a.tar.gz | vacpack extract-tar-gz --strip-components 1 --output ./a
```
