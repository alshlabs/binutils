# Claude Code (`claude`)

[Claude Code](https://code.claude.com/docs), started with extra environment variables. Nothing is downloaded when it runs.

Every argument is forwarded to Claude Code:

```bash
claude
claude -p "task"
```

## Environment variables

| Variable | Value | Can be overridden | Why |
| --- | --- | --- | --- |
| `DISABLE_UPDATES` | `1` | No | Turns off background updates, `claude update` and `claude install`, which would install a copy without this wrapper |
| `CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN` | `1` | Yes | Keeps the conversation in the terminal's normal screen and scrollback |

Where it can be overridden, a value in your environment wins. The rest of your environment is passed on unchanged. The variables are set in [`src/main.rs`](src/main.rs).

## Files

The release archive can be extracted into any folder, and moved later. Keep `bin` and `lib` together; to put `claude` on your `PATH`, link to `bin/claude` or add `bin`.

```text
bin/claude      this wrapper
lib/claude      Claude Code
```

Settings and credentials stay where Claude Code keeps them, by default `~/.claude`.

On Linux, Claude Code is the glibc build, so it won't run on musl distributions such as Alpine.

## Versions

`claude` releases have their own version, separate from Claude Code's. `claude --version` prints the version of Claude Code.

`manifest.json` is Claude Code's signed release manifest, and sets the version and checksums to ship. `just update` in this folder replaces it with the latest one after verifying its signature, which needs `gpg`.

## Updating

There is no `self-update`. Delete the folder and extract the [latest release](https://github.com/alshlabs/binutils/releases/tag/claude-latest) again, see [Install](../../.docs/install/README.md).

## License

The wrapper is MIT. Claude Code is Anthropic's, under [its own terms](https://code.claude.com/docs/en/legal-and-compliance).
