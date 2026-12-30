# Install

Each binary has its own [releases](https://github.com/alshlabs/binutils/releases), tagged `<name>-v<version>`, and a `<name>-latest` release that always holds the newest one. The steps below install `dsh`; for another binary, replace the name.

Download the executable for your platform and put it on your `PATH`. I normally do so under `$HOME/.local/portobello`, with the harnesses' files in a `home` folder next to it.

Releases are built for Linux (AMD64, ARM64), MacOS (Apple Silicon) and Windows (AMD64, ARM64).

```bash
# Linux and MacOS: run the line for your platform

# Linux AMD64
mkdir -p "$HOME/.local/portobello" && \
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# Linux ARM64
mkdir -p "$HOME/.local/portobello" && \
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# MacOS ARM64 (Apple Silicon)
mkdir -p "$HOME/.local/portobello" && \
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-macos-arm64.tar.gz | tar -xvzf - -C "$HOME/.local/portobello"

# Add these lines to your ~/.bashrc or ~/.zshrc
export PORTOBELLO_HOME="$HOME/.local/portobello/home"
export PATH="$HOME/.local/portobello:$PATH"

# Run it
dsh web
```

The Linux binaries are static (musl), but the Node.js they download is a glibc build, so dsh won't run on musl distributions such as Alpine.

## Windows

```powershell
# Windows (modern windows comes with "curl" and "tar")
$dir = "$HOME\.local\portobello"
New-Item -ItemType Directory -Force $dir | Out-Null

# Windows AMD64
curl.exe -L -o "$env:TEMP\dsh.tar.gz" https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-windows-amd64.tar.gz

# Windows ARM64
curl.exe -L -o "$env:TEMP\dsh.tar.gz" https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-windows-arm64.tar.gz

tar -xvzf "$env:TEMP\dsh.tar.gz" -C $dir
Remove-Item "$env:TEMP\dsh.tar.gz"

# Set PORTOBELLO_HOME and add the folder to your PATH (for this terminal, and for new terminals)
$env:PORTOBELLO_HOME = "$dir\home"
[Environment]::SetEnvironmentVariable("PORTOBELLO_HOME", "$dir\home", "User")
$env:Path += ";$dir"
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (";$userPath;" -notlike "*;$dir;*") { [Environment]::SetEnvironmentVariable("Path", "$userPath;$dir", "User") }

# Run it
dsh web
```

## Uninstall

Everything is installed in `$HOME/.local/portobello` (other than each harness's user config).

To uninstall, delete the folder and remove it and `PORTOBELLO_HOME` from your shell profile or environment.

```bash
# Linux and MacOS
rm -rf "$HOME/.local/portobello"

# Windows (PowerShell)
Remove-Item -Recurse -Force "$HOME\.local\portobello"
```

## Multi-User

You may have several users on your system and want them all to share the same harness installs.

```bash
# Linux AMD64 (use dsh-linux-arm64 or dsh-macos-arm64 for other platforms)
sudo mkdir -p "/usr/local/portobello" "/usr/local/bin" && \
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | sudo tar -xvzf - -C "/usr/local/portobello" && \
sudo ln -sf "/usr/local/portobello/dsh" "/usr/local/bin/dsh"

# Every user needs the same PORTOBELLO_HOME, e.g. in /etc/environment or /etc/profile.d/portobello.sh
export PORTOBELLO_HOME="/usr/local/portobello/home"

# Install the harnesses (the first start must run as root, as users can't write there)
sudo --preserve-env=PORTOBELLO_HOME dsh --version

# Run it (any user)
dsh web

# Upgrade (as root)
sudo --preserve-env=PORTOBELLO_HOME dsh portable update
sudo dsh portable self-update
```

## Development

```bash
cargo build
cargo test
cargo xfmt --check                                      # formatting (cargo install cargo-xfmt)
cargo clippy --all-targets --workspace -- -D warnings   # lints, as run in CI

# release files in target/out/<name> (needs https://just.systems), for all commands or only the named ones
just build x86_64-unknown-linux-musl
just build x86_64-unknown-linux-musl git-ai rrm
```

The Node.js, harness and pnpm versions that `just build` puts in `target/out/dsh` are pinned at the top of `cmd/dsh/justfile`.

To release a binary, bump `version` in its `cmd/<name>/Cargo.toml` (the folder is in snake_case, e.g. `cmd/git_ai`) and merge to `main`. `.github/workflows/release.yaml` runs `just build` for every binary whose `<name>-v<version>` release doesn't exist yet, publishes the contents of its `target/out/<name>` as `<name>-<os>-<arch>.tar.gz`, and moves `<name>-latest` to it.

Each command is a binary crate in `cmd/<name>`. Logic shared between commands (downloading and installing Node.js, archives, HTTP, process exec, the home folder) lives in library crates in `platform/<name>`. See `AGENTS.md` for the conventions.
