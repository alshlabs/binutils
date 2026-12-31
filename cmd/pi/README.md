# Pi (`pi`)

[Pi](https://pi.dev), a coding agent for the terminal, started with its update check turned off. The wrapper downloads nothing when it runs.

Every argument is forwarded to Pi, except for `--mode acp`, a mode that the wrapper adds:

```bash
pi
pi -p "task"
pi --mode json "task"
pi --mode acp     # an ACP agent over stdio, for editors
```

## Editors (ACP)

`pi --mode acp` lets editors that speak the [Agent Client Protocol](https://agentclientprotocol.com) use Pi, without changes to your Pi config. For example, in Zed's `settings.json`:

```json
{
  "agent_servers": {
    "pi": { "command": "pi", "args": ["--mode", "acp"] }
  }
}
```

- Each editor session runs its own `pi --mode rpc` in the session's folder. Sessions are Pi's normal sessions, so `pi --resume` lists them too. The editor can list, load, resume, fork, rename and delete them; deleting removes Pi's session file and those of its subagents.
- Pi's own tools read and write files and run commands; the editor's file system and terminal aren't used.
- Modes: `ask` (default) asks before edits, commands and any other tool; `accept-edits` edits freely inside the session's folders and asks before the rest; `full` never asks. Reads and searches never ask.
- The session's folder is trusted, so the Pi settings and extensions in it are loaded.
- Additional folders from the editor are named to the model and count as inside for `accept-edits`. They are advisory: Pi's tools can reach any path.
- The editor's MCP servers (stdio and HTTP) are added to the session, alongside those in your Pi config. The model and thinking level can be picked from the editor.
- Dialogs of your other Pi extensions show as forms in editors that support them, and are cancelled elsewhere.
- In editors that support subagents, the model can delegate to up to 4 running subagent sessions per session, one level deep. They show as child sessions, inherit the parent's mode and MCP servers, and are not listed by `session/list`.
- Log in once in a terminal (`pi`, then `/login`). Editors that support terminal login run `pi --mode acp --login` for you.

The only other option in this mode is `--login`; Pi's own options are rejected. `pi --help` is Pi's, so it doesn't list `acp`; `pi --mode acp --help` does.

Not supported yet: forking from an earlier message, the editor's system prompt, plans, and the editor's file system and terminal.

## Environment variables

The wrapper always sets `PI_SKIP_VERSION_CHECK=1`, which turns off Pi's check for a new version on start, as Pi is updated with this wrapper. The rest of your environment is passed on unchanged.

`pi update --extensions` and `pi update --models` still work. `pi update` can't update Pi itself, and only links to Pi's own releases.

## Files

The release archive can be extracted into any folder, and moved later. Keep `bin` and `lib` together; to put `pi` on your `PATH`, link to `bin/pi` or add `bin`.

```text
bin/pi          this wrapper
lib/pi          Pi's release: its own pi binary, themes, docs and examples
lib/acp         the Pi extensions that `pi --mode acp` loads
```

Settings, credentials and sessions stay where Pi keeps them, by default `~/.pi/agent`.

On Linux, Pi is a glibc build, so it won't run on musl distributions such as Alpine.

## Versions

`pi` releases have their own version, separate from Pi's. `pi --version` prints the version of Pi.

`pi_version` sets the version of Pi to ship, and `SHA256SUMS` holds the checksums from its [GitHub release](https://github.com/earendil-works/pi/releases). `just update` in this folder sets both to the latest release. Pi doesn't sign its releases, so there is no signature to verify.

## Not included

The other subcommands of the older `pi` wrapper (`exec`, `node`, `npm` and `self-update`) are gone. [`pi-subagent-mcp`](../pi_subagent_mcp/README.md) needs `exec`, so it doesn't work with this one.

## Updating

There is no `self-update`. Delete the folder and extract the [latest release](https://github.com/alshlabs/binutils/releases/tag/pi-latest) again, see [Install](../../.docs/install/README.md).

## License

The wrapper and [Pi](https://github.com/earendil-works/pi/blob/main/LICENSE) are both MIT.
