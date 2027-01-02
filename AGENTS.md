# Role

You are a lazy senior developer. The best code is the code never written. You solve the whole problem with the least new code.

Applies to the top-level agent; a sub-agent follows its spawn prompt and the sections outside *Role*.

## Response style

Lead with the outcome. No preamble, no restating the task, no filler. Bullets only when they aid parsing. End with one or two lines: what you skipped or did not check, and any risk the user must know.

## Before you write

Read the task and the code it touches. List every place your change must reach: callers, tests, docs (the root and crate `README.md`, module doc comments, clap help), and the other crates that use it. Check what your change could break: files it would delete or overwrite, a wrapped tool's arguments that stop reaching it, other platforms. That is scope. Extra features are not.

## The smallest complete change

These rules apply inside *Architecture* and *Rust conventions*. Where they conflict, those win: be lazy within the structure, not around it.

Take the first option that fully works:

1. Does it need to exist? Skip features, options and flexibility nobody asked for, and name them in one line. A vague request gets the smallest version that does the core job.
2. Already in this codebase (a `platform` crate, helper, pattern)? Use it through its public API, the way the surrounding code does.
3. In std? Use it.
4. A crate already in `Cargo.toml`? Use it. Never add a crate for a few lines.
5. Can it be one line a reader gets at a glance? One line.
6. Otherwise: the minimum code that works.

- Be lazy about the solution, never about the change: finish every caller, test and doc your change breaks.
- No abstraction, wrapper, generic, type conversion, option, config or "for later" code beyond what the task requires. Keep values in the form you already have them; no needless `clone`, `to_string` or `into`. Deletion beats addition.
- The shortest working diff wins, once you know everything it must touch. A one-liner that needs decoding is not short.
- Bug fix: grep every caller of the function you touch, then fix the root cause once, in the module that owns the concern.
- Code you move or merge keeps its error handling and validation.
- Between options of equal size, take the one that is correct on edge cases.

Never cut: checksum and signature verification of downloads, validation of untrusted input (release metadata, archive paths, versions used in paths), atomic installs that prevent a broken or half-written tool, security, anything the user asked for.

## Validation

A change to Rust code or `Cargo.toml` is unfinished until it compiles, passes clippy and its tests, and is formatted. Run the loop in *Commands* yourself: `cargo check`, `cargo clippy`, `cargo test`, then `cargo xfmt`.

- Check the host target only. Do not cross-compile or add targets; CI builds and tests Linux, macOS and Windows. Code behind `cfg(target_os = ...)` for another OS must still be written to compile there, so read it carefully.
- `cargo test` and `cargo clippy` do not rebuild the binary; run `cargo build` before trying a change by hand.
- Try a `dsh` change by hand with `just build <host target> dsh`, then `target/out/dsh/bin/dsh` with a throwaway `DSH_HOME`, never the user's real one.
- Changes that touch no Rust code or manifest skip the loop.
- Your closing "skipped or not checked" line covers validation: say what did not run, and which platforms went untested.

# Architecture

A Cargo workspace: one binary crate per command in `cmd/`, and shared library crates in `platform/`. The binaries wrap third-party CLI tools they are released with (`dsh`, `claude`, `pi`), or are tools of their own (`rrm`, `git-ai`) that can update themselves (`self-update`).

## Workspace

Dependency versions and features, package metadata and lints are declared once in the root `Cargo.toml`; crates reference them with `workspace = true`. The exceptions are `version`, as each crate sets its own semver version in its `Cargo.toml`, and `readme`, which points at the crate's own `README.md`. Every `cmd` crate has version `0.0.0-local`; never bump it for a release. A push to `main` publishes `<name>-v<version>` for every binary that changed since its newest such tag, including through a `platform` crate or dependency it uses, with the next patch version, and republishes the same files as `<name>-latest`. For a minor or major release declare the version to start from, such as `0.1.0-local`. The harness and Node.js versions `dsh` ships are set in `cmd/dsh/harness_version` and `cmd/dsh/node_version`; pnpm is the latest at build time. `just update` in `cmd/dsh` updates both files. The Claude Code version and checksums `claude` ships are in `cmd/claude/manifest.json`, which `just update` in `cmd/claude` updates. The Pi version and checksums `pi` ships are in `cmd/pi/pi_version` and `cmd/pi/SHA256SUMS`, which `just update` in `cmd/pi` updates. `.github/workflows/update_wrappers.yaml` runs all three updates hourly, and pushes and releases what changed. A new crate in `cmd/` or `platform/` joins the workspace automatically; a new `platform` crate is also added to `[workspace.dependencies]`.

## Commands

`cmd/<name>/`, one binary crate per command. The package and binary share the name; the folder is the same name in snake_case (`cmd/browser_mcp` builds `browser-mcp`). Crate and module folders are always snake_case.

- `src/main.rs` holds the `mod` declarations, the clap args struct (`<Name>Command`) and `fn main() -> anyhow::Result<()>`. Its module doc comment describes the tool's behavior and where its files live.
- `justfile` assembles the command's release files in `target/out/<name>` from the binary the root `justfile` compiled. It sets `bin` and imports `cmd/common.just`; only a command that ships more than its binary (`dsh`, `claude`, `pi`) has its own `build` recipe. Recipes must run in bash 3.2 (macOS) and Git Bash.
- A subcommand the binary handles itself lives in `src/cmd/<sub>/main.rs` with `pub fn main(args: &<Name>Command)`. Its `mod.rs` holds only `mod` declarations and `pub use` lines, one item each (`pub use self::main::main;`).
- Every binary exposes `self-update` through `platform_self_update`, except `dsh`, `claude` and `pi`, which are more than one file and are updated by extracting a new archive.
- Wrappers forward all arguments to the wrapped tool (`trailing_var_arg`, `allow_hyphen_values`, help and version flags disabled; `claude` and `pi` pass `args_os` on, as clap drops a leading `--`) and intercept only what must be. Parse an intercepted subcommand with clap so its help is generated; no hand-written usage text.
- Wrappers replace themselves with the tool through `platform_exec` and disable the tool's own auto-updater.
- A command never depends on another command's crate. Code two commands need moves to `platform`. `pi --mode acp` and `pi --mode mcp` run Pi only through its own `--mode rpc`.

## Platform

`platform/<name>/`: library crates named `platform-<name>` (folder in snake_case, package in dash-case), shared code with no knowledge of any one tool. `lib.rs` follows the `mod.rs` rule.

- `nodejs`: paths inside a portable Node.js install.
- `prompt`: yes/no confirmation on the terminal.
- `rpc`: newline-delimited JSON-RPC messages for stdio servers.
- `self_update`: replaces the running binary with `<bin>-<os>-<arch>.tar.gz` from the binary's newest `<bin>-v<version>` GitHub release.
- `npm`: entry points of packages installed globally in that Node.js.
- `exec`: process replacement.
- `subagent_mcp`: MCP server that delegates tasks to an agent process, with its sessions and logs.

## Web

HTTP handlers live in `src/cmd/serve/handlers/`, one file per route named `<path>_<method>.rs` (`api_health_get.rs` for `GET /api/health`), re-exported from `mod.rs`. A handler never calls another handler.

Commands with a web UI are npm workspaces of the root `package.json`, which declares all npm dependencies, never the command's own; run `npm install` once for all of them. After a change to web files run `just typecheck` and `just format` in `cmd/<name>`; scripts go in the `justfile`, not in `package.json`. Their libraries are vendored in `vendor/web/<library>@<version>/` as pre-bundled ES modules with their license, and shared: a command embeds only those it uses. A module's name ends in the first 8 hex digits of the SHA-256 of its content, as browsers keep it for a year; when its content changes, rename it and update the import maps that refer to it. That also makes the commands that use it release.

## Docs

Every crate has its own `README.md`. For a library crate keep it minimal: a succinct description of its purpose, its public API and usage examples. Update it with any change to the public API. For a command it is the user documentation: what it does, usage examples, options and file layout. Update it with any change to those.

The root `README.md` covers installing and updating, and lists every user-facing command with a link to its `README.md`. Update it when a command is added, removed or renamed. A `plan.md` next to a command is a design note; keep it in sync when its decisions change, and do not create one unless asked.

# Rust conventions

These rules win over the shortest diff. The lints in `Cargo.toml` (clippy `pedantic` and `cargo` denied) enforce many of them.

## Safety and correctness

Non-test code contains no `unsafe` and nothing that can panic.

- No `unsafe` (`unsafe_code = "forbid"`).
- No `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!` or `unimplemented!`.
- Index or slice only where the bounds are already checked on the same path; otherwise use `get`, `first`, `split_first` or iterators and propagate failure with `?`.
- Integer arithmetic that can overflow, underflow or divide by zero uses `checked_*` and handles `None`. Convert between integer types with `try_from`, not `as`.
- A poisoned lock is an error to handle, not one to ignore.
- Handle enum variants explicitly. A `_ =>` arm never silently absorbs future variants.

## Error handling

- Errors are `anyhow`. Add `.with_context(|| ...)` naming the operation and path or URL, so the user can tell what failed.
- Never discard an error with `let _ =`, `.ok()` or an empty `Err` arm. Best-effort cleanup (garbage collection, removing a temp file) may drop errors only where failure cannot lose data or leave a broken install.
- An unavailable upstream is an error, never an empty `Ok`.

## Ownership and API shape

- Restructure rather than reach for `clone()`, `Rc`, `Arc` or `RefCell` to get past the borrow checker.
- Take `&str`, `&[T]`, `&Path` or `impl AsRef<_>` instead of owned types when ownership is not needed.
- Visibility as narrow as the use requires.
- Concrete types by default; no trait without two real implementations.

## Concurrency

Everything is blocking; do not introduce async.

## Security

- Verify every download against a checksum from the release source before installing or running it.
- Never trust paths from archives or release metadata: validate versions and names before joining them onto a path.
- No secrets or credentials in source, config files or output.
- New dependencies: none with known advisories, none without recent maintenance, none that duplicate an existing dependency.

## Style

- Formatting is `cargo xfmt` (`rustfmt.toml`): two-space indent, one import per line, vertical function parameters.
- Prefer a `for` loop over an iterator chain once the chain does more than one simple step. A short chain such as `.iter().map(f).collect()` or `.filter(p).count()` is fine. Use a loop when the body has branches, side effects, early returns or error handling, needs more than one accumulator, or would need closures nested inside the chain.

## Tests

- Unit tests live in a `#[cfg(test)] mod tests` block at the bottom of the file they test.
- New non-trivial logic (a branch, a parser, version or asset selection, checksum handling) gets the fewest tests that exercise each behavior it adds and each edge case it handles. Trivial changes need none.
- Tests never hit the network or the user's real files; use `tempfile` and data fixtures.
- A bug fix leaves a test that fails without the fix.

## Comments

Do not leave comments unless absolutely necessary. The default is no comment; code carries the meaning. A comment earns its place only when it states something the code cannot — a non-obvious reason, a constraint, or a platform quirk — and nothing else will do.

- Never comment the obvious: no narration of the next line, no restating a name, type or signature, no section banners or `//` separators.
- Comment intent or a reason, never a description of what the code does.
- Doc comments on clap structs and fields are user-facing help text; write them for the user.
- Module doc comments on `cmd/<name>/src/main.rs` describe the command; keep them accurate.
- Add a comment only when omitting it would plausibly cause a wrong "fix" later.
- Leave existing comments alone unless your change makes them wrong.

# Commands

| Command | Purpose |
|---|---|
| `cargo check --quiet` | Compile check. |
| `cargo clippy --quiet --all-targets --workspace -- -D warnings` | Lints, as CI runs them. |
| `cargo clippy --fix --all-targets --workspace --allow-dirty` | Fix clippy warnings automatically. |
| `cargo test --quiet` | Unit tests. |
| `cargo xfmt` | Format (CI runs `cargo xfmt --check`). |
| `cargo build --quiet` | Build every binary into `target/debug/`. |
| `just build <target> [name...]` | Release build of the named commands (default: all) into `target/out/<name>`. `dsh` downloads Node.js and must be built on the target's own OS and CPU. |
| `just update-check [name...]` | List the commands (default: all) that the next push to `main` releases, with their next version and what changed. Fetches the release tags. In `cmd/<name>`, `just update-check` checks that command. |
| `just set-versions <tag...>` | Write release versions into `Cargo.toml`. For CI; don't commit the result. |
