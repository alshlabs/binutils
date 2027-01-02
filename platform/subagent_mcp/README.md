# platform-subagent-mcp

The parts shared by MCP servers over stdio that delegate tasks to an agent process: the MCP protocol with the tools `run`, `list_models`, `list_sessions` and optionally `compact`, progress and cancellation, logs, session folders, and the agent process.

## API

- `Subagent`: the trait a server implements for its agent. `Descriptions` holds its tool descriptions. An agent that can compact its sessions sets `Descriptions::compact` and implements `Subagent::compact`.
- `serve(&subagent, sessions_dir, input, out)`: deletes session logs older than 7 days, then serves MCP until `input` closes. Every call gets a `Call`, `run` a `RunInput` and `compact` a `CompactInput`; both return a `RunExecution`, with a `RunFailure` on error. Its `context` is the size of the session's context, which is added to the result.
- `run_dir(name)`: the folder for sessions, `~/.cache/<name>`.
- `Call::log_run(session_dir, settings, run)`: logs a run in its session's folder, from its start and settings to how it ended. Keep the session locked until it returns.
- `Call::log_entry(message)`: adds an entry to the log of the run.
- `find_log(sessions_dir, call)`: the log of the session that Claude Code created with the tool call `call`, which its first entry names.
- `log_response(path, from)`: the log from a byte on, for a web page. `LOG_JS` is a script that parses it there.
- `log_path(session_dir)`: that log. Entries start with a UTC time, their other lines with two spaces.
- `Process`: an agent that reads and writes one JSON message per line. `finish` returns the stderr of one that exited, and `close` ends one that hasn't.
- `drive(call, child, on_event)`: passes the agent's messages to `on_event`, which returns `Step`s, until a `LoopEnd`. `Step::Note` is logged and sent as progress, `Step::Log` only logged, `Step::Progress` only sent, and `Step::Delta` (streamed text of a `DeltaKind`) only logged. `WorkerInput` is what arrives in `Call::inputs`.
- `stop_child(child)` and `collect_output(handle)`: for agent processes started without `Process`.
- `create_session_dir`, `remove_session_dir`, `valid_session_id`, `lock_session` (until its `SessionLock` is dropped), `session_running`, `read_session_meta` and `write_session_meta`: session folders. Session IDs are `<server pid>_<random>`.
- `check_fixed`: refuses input that differs from what a session was created with.
- `resolve_cwd` and `normalize_cwd`: the folder to run in.
- `tool_text`, `tool_error` and `short_text`: tool results and labels.

## Example

```rust
use platform_subagent_mcp as subagent_mcp;

let sessions_dir = subagent_mcp::run_dir("my-agent")?.join("sessions");
let agent = MyAgent { sessions_dir }; // implements `Subagent`
subagent_mcp::serve(&agent, &agent.sessions_dir, std::io::stdin(), &mut std::io::stdout().lock())?;
```
