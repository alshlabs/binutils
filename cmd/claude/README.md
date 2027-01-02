# Claude Code (`claude`)

[Claude Code](https://code.claude.com/docs), started with extra environment variables. Nothing is downloaded when it runs.

Every argument is forwarded to Claude Code, except the subcommand `web`:

```bash
claude
claude -p "task"
```

## Web page

```bash
claude web
```

Serves a web page for Claude Code and prints its address, `http://127.0.0.1:7000` or the next free port up to 7099. Ctrl+C stops it, and Claude in all its chats.

**Claude works in the current folder without asking for permission**, as with `--dangerously-skip-permissions`. Only this machine can open the page, and other websites can't use it, but other users of this machine can: don't run it where you don't trust them. As root, Claude Code refuses to work this way unless `IS_SANDBOX=1` is set.

The tabs at the top switch between chats and can be dragged into another order. `+` starts another one, and `×` closes one and stops Claude in it, after asking if it is still working. A closed chat can be resumed. Chats go on working while another is shown, or while no browser shows the page. They all work in the same folder, so they can change each other's files. Once a chat has started subagents, a second row of tabs lists them, and shows the conversation of each. Prompts go to Claude, so the box for them is only on `main`. Tasks given to Pi through [`pi --mode mcp`](../pi/README.md), added to Claude Code with the name `pi`, are in that row too, with one tab for each Pi session. The bar at the bottom shows the model, time and context of the subagent that is shown, and for Pi also its output tokens per second, as `pi --mode mcp --watch` does. `×` closes the tab of a subagent. If it is still working, that stops it after asking; Pi can't be stopped this way and goes on. Its tab comes back when Claude continues the session. `↺` at the right of that row lists all subagents of the chat, and choosing a closed one brings its tab back. The model's name at the bottom, or `/model`, changes the model of the chat.

An empty chat lists the conversations of the folder: choose one to resume it, also with Down and Enter, or to go to its tab if it is open. `/resume` opens that list from any chat, and `/clear` replaces a chat with an empty one. `/fork` opens a copy of the conversation in a new tab, and both go on separately; Claude Code stores the copy with its first prompt. The subagents so far are in the copy only until it is closed. `/rewind` lists the prompts of a chat, and opens a copy that ends before the chosen one, with that prompt in the box to change it. It doesn't undo changes to files. The subagents of a resumed conversation are in the list behind `↺`, but not the Pi sessions that Claude Code moved to the background. Don't continue a conversation here while it is open in a terminal, as both would write to it.

The icon at the right of the tabs switches between the colors of the system (`◐`), light (`☀`) and dark (`☾`). The browser remembers it for the address of the page, including its port.

The browser can install the page as an app with its own window. The app opens the address and port it was installed from, so `claude web` has to be running there.

Every conversation has its own address: `/<chat>`, or `/<chat>/<subagent>`.

Enter sends a prompt and Shift+Enter starts a new line. The `▴` next to the prompt makes its box as tall as the page, until the prompt is sent. After a turn the empty box can show a prompt that Claude Code suggests, which costs some tokens: Tab or Right takes it over to edit or send it. Paste or drop images and text files on the page, or choose them with `+`, to send them with the prompt. Large images are scaled down to the 2576 pixels that Claude sees. Texts, also SVGs, can have up to 256 KB. A prompt sent while Claude works is queued. Esc interrupts Claude.

`web` is only the subcommand as the first argument. To start Claude Code with the prompt "web", use `claude -- web`.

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

The wrapper is MIT. The page of `claude web` includes [htm](https://github.com/developit/htm) (Apache-2.0) and [Preact](https://github.com/preactjs/preact) (MIT), with their licenses in [`platform/http/vendor`](../../platform/http/vendor). Claude Code is Anthropic's, under [its own terms](https://code.claude.com/docs/en/legal-and-compliance).
