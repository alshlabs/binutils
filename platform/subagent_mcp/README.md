# platform-subagent-mcp

The parts shared by MCP servers over stdio that delegate tasks to an agent process: the MCP protocol with the tools `run`, `list_models` and `list_sessions`, progress and cancellation, logs, session folders, and the agent process.

## API

- `Subagent`: the trait a server implements for its agent. `Descriptions` holds its tool descriptions.
- `serve(&subagent, log_dir, input, out)`: serves MCP until `input` closes. Every call gets a `Call`, and `run` a `RunInput`; it returns a `RunExecution`, with a `RunFailure` on error.
- `run_dir(env_var, default_name)`: the folder for logs and sessions, from a variable or in `~/.cache`.
- `Process`: an agent that reads and writes one JSON message per line. `finish` returns the stderr of one that exited, and `close` ends one that hasn't.
- `drive(call, child, on_event)`: passes the agent's messages to `on_event`, which returns a `Step`, until a `LoopEnd`. `WorkerInput` is what arrives in `Call::inputs`.
- `stop_child(child)` and `collect_output(handle)`: for agent processes started without `Process`.
- `create_session_dir`, `remove_session_dir`, `valid_session_id`, `lock_session` (until its `SessionLock` is dropped), `read_session_meta` and `write_session_meta`: session folders.
- `check_fixed`: refuses input that differs from what a session was created with.
- `resolve_cwd` and `normalize_cwd`: the folder to run in.
- `tool_text`, `tool_error` and `short_text`: tool results and labels.

## Example

```rust
use platform_subagent_mcp as subagent_mcp;

let run_dir = subagent_mcp::run_dir("MY_RUN_DIR", "my-run")?;
let agent = MyAgent { sessions_dir: run_dir.join("sessions") }; // implements `Subagent`
subagent_mcp::serve(&agent, &run_dir, std::io::stdin(), &mut std::io::stdout().lock())?;
```
