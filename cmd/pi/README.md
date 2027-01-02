# Pi (`pi`)

[Pi](https://pi.dev), a coding agent for the terminal, started with its update check turned off. The wrapper downloads nothing when it runs.

Every argument is forwarded to Pi, except for `--mode acp` and `--mode mcp`, modes that the wrapper adds:

```bash
pi
pi -p "task"
pi --mode json "task"
pi --mode acp     # an ACP agent over stdio, for editors
pi --mode mcp     # an MCP server over stdio, for other agents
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
- Notifications, messages and errors of your Pi extensions, retries and automatic compaction show in the chat.
- `/compact [instructions]` compacts the context, with optional instructions for the summary. The editor lists it first; until it finishes, the session is busy and steering is refused.
- In editors that support subagents, the model can delegate to up to 4 running subagent sessions per session, one level deep. They show as child sessions, inherit the parent's mode and MCP servers, and are not listed by `session/list`.
- Log in once in a terminal (`pi`, then `/login`). Editors that support terminal login run `pi --mode acp --login` for you.

The only other option in this mode is `--login`; Pi's own options are rejected. `pi --help` is Pi's, so it doesn't list the modes added here; `pi --mode acp --help` and `pi --mode mcp --help` do.

Not supported yet: forking from an earlier message, the editor's system prompt, plans, and the editor's file system and terminal.

## Other agents (MCP)

`pi --mode mcp` is an MCP server that lets other agents delegate tasks to Pi. For example, in Claude Code:

```bash
claude mcp add --scope user pi -- pi --mode mcp
pi --mode mcp --install claude    # optional
```

`--install claude` adds the skill `/pi-subagent-review-loop`, with which Claude delegates the coding of a plan to Pi, reviews it and sends back fixes. It is written to `~/.claude/skills`, or `skills` in `CLAUDE_CONFIG_DIR`. Run it again after an update of `pi` to update the skill; it asks before it replaces one that is different.

| Tool | |
| --- | --- |
| `run` | Gives Pi a task and returns its final answer, a session ID and the size of its context. |
| `compact` | Replaces the older messages of a session with a summary, to reduce its context. Returns the size before and after. |
| `list_models` | Lists the models Pi can use, with the thinking levels each supports. |
| `list_sessions` | Lists the 20 most recently used sessions, newest first. |

- Pass `session_id` to `run` to continue a session with its context kept. Its `cwd`, `model` and `read_only` settings are fixed when it is created.
- `compact` needs a `session_id`, and takes `instructions` on what the summary must keep. It can't compact a session that is running. The size after is Pi's estimate.
- `read_only` only lets Pi read and search files, and turns off its MCP servers.
- `thinking` can change on every run: `off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`. Pi uses the nearest level the model supports. Without it, a new session uses Pi's own setting and a continued one the level it last used.
- Progress is sent as MCP progress notifications and written to the session's log, see [Watching sessions](#watching-sessions).
- Dialogs of your Pi extensions are cancelled, as there is nobody to answer them.
- Cancelling a call or closing the server's stdin stops the Pi it started.
- A new session whose first run saves no conversation is removed. Other sessions are never deleted automatically.

| Variable | |
| --- | --- |
| `PI_MODEL` | The default model (default `prospecta/deepseek-flash`). |

It replaces `pi-subagent-mcp`.

### Watching sessions

Some agents don't show the progress of a task. These commands do, for the sessions of every running server:

```bash
pi --mode mcp --list                          # the sessions, running ones first
pi --mode mcp --tail 1049_cUPfldVc4WHO        # follow one, in local time and with colors
pi --mode mcp --tail-raw 1049_cUPfldVc4WHO    # the same, as the log is stored
pi --mode mcp --watch                         # show them all on a web page
pi --mode mcp --tidy                          # delete the sessions that aren't running
```

```text
SESSION            STATUS   LAST ACTIVE  CWD                TASK
1049_cUPfldVc4WHO  running  3s ago       /home/me/binutils  Write the second half of step 03
1049_Qm2vTz81LbXe  idle     40m ago      /home/me/binutils  Write the first half of step 03
2210_x8Kq21LmPz0a  idle     12m ago      /home/me/other     Review the parser
```

Running sessions come first, and both parts are sorted by ID. An ID starts with the process ID of the server that created the session, which keeps the sessions of one agent together. It doesn't change when another server continues the session.

`--tail` and `--tail-raw` print the log so far, and exit when the session's run ends. `--tail` has no colors if its output isn't a terminal or `NO_COLOR` is set. It removes control characters; `--tail-raw` doesn't. The log holds what started the run, its settings, tool calls with their output, text and thinking as Pi writes them, and how the run ended, with times in UTC:

```text
2027-01-01T03:05:12Z started by claude-code (pid 1049) for toolu_01N1Lb2UucrGQq5wBtLmgX4T
2027-01-01T03:05:12Z model=prospecta/deepseek-flash thinking=default read_only=false cwd=/home/me/binutils
2027-01-01T03:05:13Z [thinking] I should read the brief first
2027-01-01T03:05:16Z bash: cat brief.md
2027-01-01T03:05:16Z [output] bash: cat brief.md
  # Brief
  Write the second half of step 03
2027-01-01T03:05:24Z [text] The queue belongs in server.rs
  so I'll start there.
2027-01-01T03:06:14Z tokens: 12840 output in 56s, 229 tok/s, context 48210/700000 (6%)
2027-01-01T03:09:40Z summary:
  time      4m28s total, 3m0s model, 1m28s other
  tokens    41300 output, 229 tok/s, 154 tok/s overall
  context   112627/700000 (16%)
  activity  24 responses, 31 tool calls, 2 failed
2027-01-01T03:09:40Z done
```

The ID after `for` is that of the tool call in Claude Code, by which [`claude web`](../claude/README.md#web-page) finds the session. `thinking` is the level that was asked for, or `default` if none was.

After a response, and at most every 10 seconds, `tokens` shows what the run used so far: output tokens with thinking, the time from each request to the end of its response, and the speed from both. `context` is the current size of the context and the model's limit. Every run that got a response ends with a summary; its `overall` speed includes the time of tools.

When a tool call ends, its output is logged as Pi gets it, which is up to 50 KB. `--tail` leaves it out; `--tail-raw` and the pages show it. Every session has one log, which its later runs append to. When a server starts, it deletes logs that weren't written to for 7 days; the sessions can still be continued.

`--watch` serves a page on `http://localhost:4774`, or another port with `--watch 8080`, until you stop it. It lists the sessions of every server with their status, and follows the log of the one you select. It reads the same files as `--list` and `--tail`, so it can be started and stopped at any time, and shows sessions that were started before it. The status is `running`, or how the last run ended: `done`, `failed`, `aborted`, or `interrupted` if its server was killed. It is `idle` if the log was deleted.

The page can't be opened from other machines. Forward the port to see it from one:

```bash
ssh server -L 4774:localhost:4774
```

Logs can hold code and secrets, and every user of the machine can open the page while it is served.

`--tidy` deletes every session that isn't running, of all servers, with its conversation and log. It doesn't ask first, and agents can't continue those sessions afterwards.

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

Settings, credentials and sessions stay where Pi keeps them, by default `~/.pi/agent`. Those of `pi --mode mcp` are in `~/.cache/pi`:

```text
~/.cache/pi/sessions/<id>/
  meta.json      its folder, model, read_only setting and task
  lock           locked while it runs
  log            what it did
  *_<id>.jsonl   Pi's conversation
~/.cache/pi/notes/<repo>-<plan>/
  index.md       the state of a plan, kept by /pi-subagent-review-loop
  tasks/         briefs, where the plan isn't enough
  notes/         facts that later tasks need, by subject
```

Your plan can be anywhere, and the skill changes it only when you change a requirement. Its notes are working files that you don't have to read or edit. The skill deletes them once the plan is finished. When a server starts, it deletes those in which nothing changed for 30 days. `--tidy` leaves them alone.

On Linux, Pi is a glibc build, so it won't run on musl distributions such as Alpine.

## Versions

`pi` releases have their own version, separate from Pi's. `pi --version` prints the version of Pi.

`pi_version` sets the version of Pi to ship, and `SHA256SUMS` holds the checksums from its [GitHub release](https://github.com/earendil-works/pi/releases). `just update` in this folder sets both to the latest release. Pi doesn't sign its releases, so there is no signature to verify.

## Not included

The other subcommands of the older `pi` wrapper (`exec`, `node`, `npm` and `self-update`) are gone.

## Updating

There is no `self-update`. Delete the folder and extract the [latest release](https://github.com/alshlabs/binutils/releases/tag/pi-latest) again, see [Install](../../.docs/install/README.md).

## License

The wrapper and [Pi](https://github.com/earendil-works/pi/blob/main/LICENSE) are both MIT. The page of `--watch` includes [htm](https://github.com/developit/htm) (Apache-2.0) and [Preact](https://github.com/preactjs/preact) (MIT), with their licenses in [`platform/http/vendor`](../../platform/http/vendor).
