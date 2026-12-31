# pi-subagent-mcp

`pi-subagent-mcp` runs an MCP server over stdio that exposes three tools to other agents: `run` delegates a task to `pi` and returns its final answer and session ID, `list_sessions` returns the 20 most recently used sessions newest first with seconds since each was last used, and `list_models` lists the models `pi` can use with the thinking levels each supports. Pass `session_id` to `run` to continue a session with its context kept; its `cwd`, `model` and `read_only` settings are fixed when the session is created. `thinking` sets the thinking level and can change on every run (`off`, `minimal`, `low`, `medium`, `high`, `xhigh` or `max`; `pi` uses the nearest level the model supports). Without it, a new session uses `pi`'s own setting and a continued one the level it last used. Progress is written to MCP progress notifications and to a log under `PI_RUN_DIR` (default `~/.cache/pi-run`). Sessions live under `PI_RUN_DIR/sessions/<id>/`. A new session whose first run saves no conversation is removed; other sessions are never deleted automatically. `PI_MODEL` sets the default model (default `prospecta/deepseek-flash`). Log times are UTC.

All tools use the `pi` binary in the same folder as `pi-subagent-mcp`, whether or not `pi` is on `PATH`. It must be the older `pi` wrapper, which is no longer built here (the current [`pi`](../pi/README.md) has no `exec` subcommand and doesn't work): use the one in the [0.0.17 release](https://github.com/alshlabs/binutils/releases/tag/0.0.17). Cancelling a call or closing the server's stdin stops the `pi` it started.

```bash
pi-subagent-mcp
```
