# Install

Each binary has its own [releases](https://github.com/alshlabs/binutils/releases), tagged `<name>-v<version>`, and a `<name>-latest` release that always holds the newest one. The steps below install `dsh`, which has a folder of its own; for `claude` or `pi`, replace `dsh` with that name in them. Every other tool is a single binary: extract it straight into `$HOME/.local/portobello`, and add that to your `PATH`.

Releases are built for Linux (AMD64, ARM64), MacOS (Apple Silicon) and Windows (AMD64, ARM64).

```bash
# Linux and MacOS

# Create the folder, removing an older version
rm -rf "$HOME/.local/portobello/dsh" && mkdir -p "$HOME/.local/portobello/dsh"

# Run the line for your platform

# Linux AMD64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | tar -xzf - -C "$HOME/.local/portobello/dsh"

# Linux ARM64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-arm64.tar.gz | tar -xzf - -C "$HOME/.local/portobello/dsh"

# MacOS ARM64
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-macos-arm64.tar.gz | tar -xzf - -C "$HOME/.local/portobello/dsh"

# Add this line to your ~/.bashrc or ~/.zshrc
export PATH="$HOME/.local/portobello/dsh/bin:$PATH"

# Run it
dsh web
```

To update `dsh`, `claude` or `pi`, run the same steps again. Every other binary updates itself with `<name> self-update`.

The Linux binaries are static (musl), but the Node.js that `dsh` ships with, the Claude Code in `claude` and the Pi in `pi` are glibc builds, so they won't run on musl distributions such as Alpine.

## Windows

```powershell
# Windows (modern windows comes with "curl" and "tar")
$dir = "$HOME\.local\portobello\dsh"
if (Test-Path $dir) { Remove-Item -Recurse -Force $dir }   # an older version
New-Item -ItemType Directory -Force $dir | Out-Null

# Windows AMD64
curl.exe -L -o "$env:TEMP\dsh.tar.gz" https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-windows-amd64.tar.gz

# Windows ARM64
curl.exe -L -o "$env:TEMP\dsh.tar.gz" https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-windows-arm64.tar.gz

tar -xzf "$env:TEMP\dsh.tar.gz" -C $dir
Remove-Item "$env:TEMP\dsh.tar.gz"

# Add the bin folder to your PATH (for this terminal, and for new terminals)
$bin = "$dir\bin"
$env:Path += ";$bin"
$userPath = [Environment]::GetEnvironmentVariable("Path", "User")
if (";$userPath;" -notlike "*;$bin;*") { [Environment]::SetEnvironmentVariable("Path", "$userPath;$bin", "User") }

# Run it
dsh web
```

## Uninstall

Everything is installed in `$HOME/.local/portobello` (other than each harness's user config).

To uninstall, delete the folder and remove it from the `PATH` in your shell profile or environment.

```bash
# Linux and MacOS
rm -rf "$HOME/.local/portobello"

# Windows (PowerShell)
Remove-Item -Recurse -Force "$HOME\.local\portobello"
```

## Multi-User

You may have several users on your system and want them all to share the same harness installs.

```bash
# Linux AMD64 (use dsh-linux-arm64 or dsh-macos-arm64 for other platforms). Run it again to update.
sudo rm -rf "/usr/local/portobello/dsh" && \
sudo mkdir -p "/usr/local/portobello/dsh" "/usr/local/bin" && \
curl -L --url https://github.com/alshlabs/binutils/releases/download/dsh-latest/dsh-linux-amd64.tar.gz | sudo tar -xzf - --no-same-owner -C "/usr/local/portobello/dsh" && \
sudo ln -sf "/usr/local/portobello/dsh/bin/dsh" "/usr/local/bin/dsh"

# Run it (any user)
dsh web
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

### Releases

A merge to `main` releases every binary that changed: `.github/workflows/release.yaml` builds it, publishes the contents of its `target/out/<name>` as `<name>-<os>-<arch>.tar.gz` in the release `<name>-v<version>`, and moves `<name>-latest` to it. It then starts the workflow of [alshdavid/packages](https://github.com/alshdavid/packages) that updates the apt, dnf, brew and scoop packages, using the `PACKAGES_DISPATCH_TOKEN` secret.

Versions come from the release tags. The source says `0.0.0-local`, and the workflow replaces that with the patch version after the binary's newest `<name>-v*` tag. For a minor or major release, set the version to start from in `cmd/<name>/Cargo.toml` (the folder is in snake_case, e.g. `cmd/git_ai`): `0.1.0-local` releases `0.1.0`, then `0.1.1`.

`just update-check [name...]` lists what the next push to `main` releases, and why. Changes to the `platform` crates and the dependencies a binary uses count; Markdown files don't. Run it without a name in `cmd/<name>` to check only that one.

The harness and Node.js versions that `dsh` ships are set in `cmd/dsh/harness_version` and `cmd/dsh/node_version`; pnpm is the latest at build time. Run `just update` in `cmd/dsh` to set them to the harness's `latest` version on npm and the newest Node.js LTS. Changing either file releases a new `dsh`.

The Claude Code version that `claude` ships is set by `cmd/claude/manifest.json`. Run `just update` in `cmd/claude` (needs `gpg`) to set it to the latest one. Changing it releases a new `claude`.

The Pi version that `pi` ships is set by `cmd/pi/pi_version`, with its checksums in `cmd/pi/SHA256SUMS`. Run `just update` in `cmd/pi` to set both to the latest release. Changing them releases a new `pi`.

`.github/workflows/update_wrappers.yaml` runs all three every hour, pushes any change to `main` and starts the release.

Each command is a binary crate in `cmd/<name>`. Logic shared between commands (finding the bundled Node.js and its packages, self-updating, process exec) lives in library crates in `platform/<name>`. See `AGENTS.md` for the conventions.
