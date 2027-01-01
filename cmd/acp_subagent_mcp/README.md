# acp-subagent-mcp

`acp-subagent-mcp` is an MCP server over stdio that delegates tasks to any [ACP](https://agentclientprotocol.com) agent. It is given the command that starts the agent:

```bash
acp-subagent-mcp opencode acp
acp-subagent-mcp pi --mode acp
acp-subagent-mcp /path/to/server acp
```

To add it to an MCP client:

```json
{
  "mcpServers": {
    "opencode": { "command": "acp-subagent-mcp", "args": ["opencode", "acp"] }
  }
}
```

The program is looked up on `PATH`, or is a path, relative to the folder the server starts in. On Windows, name the full file of a script, such as `opencode.cmd`. The agent must already be signed in and configured. Pass secrets to it through the environment, as its command is stored with each session.

`acp-subagent-mcp self-update` updates the binary.

## Tools

- `run` delegates a task and returns the agent's last message and a session ID.
- `list_models` lists the models the agent offers, and the thinking levels of the default one. It opens an empty session in the agent to find out.
- `list_sessions` lists the 20 most recently used sessions of this agent command, newest first.

`run` takes:

| Parameter | |
| --- | --- |
| `prompt` | The task. |
| `session_id` | Continues a session with its context kept. |
| `cwd` | The folder to work in; defaults to the project. Fixed when the session is created. |
| `model` | A model from `list_models`. Fixed when the session is created. |
| `thinking` | A thinking level the agent offers for the model. |
| `read_only` | Rejects permission requests, see below. Fixed when the session is created. |

`model` and `thinking` need an agent with the matching ACP session config options. Continuing a session needs one that can resume or load sessions; for others, `run` returns no session ID.

Tool calls are reported as MCP progress notifications. Cancelling a call or closing the server's stdin cancels the agent's turn and stops the agent.

## Permissions

What the agent asks permission for is allowed. With `read_only` it is rejected, unless the agent says it is to read or search.

**`read_only` does not restrict an agent that acts without asking.** ACP has no way to enforce that, so configure the agent to ask. For OpenCode, which edits files and runs commands without asking by default, set this in `opencode.json`:

```json
{ "permission": { "edit": "ask", "bash": "ask" } }
```

`pi --mode acp` never asks. Use [`pi --mode mcp`](../pi/README.md#other-agents-mcp) for a read-only Pi.

## Environment

| Variable | |
| --- | --- |
| `ACP_MODEL` | The default model. Without it, the agent's own default is used. |

## Files

```text
~/.cache/acp/sessions/<id>/
  meta.json   the agent's command and session ID, folder, model, read_only setting and task
  lock        locked while it runs
  log         what it did
```

The log holds what started each run, its settings (`default` where none was given), tool calls, text and thinking as the agent sends them, and how the run ended, with times in UTC. Follow it with `tail -f`. When a server starts, it deletes logs that weren't written to for 7 days; the sessions can still be continued.

Conversations are stored by the agent itself. Session folders are never deleted automatically, except a new one that cannot be continued: its first run failed before the prompt was sent, or the agent cannot resume sessions.
