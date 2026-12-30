# platform-rpc

Reads and writes newline-delimited JSON-RPC 2.0 messages, for servers that talk over stdio.

## API

- `read_line(reader, buf)`: reads one record into `buf`, or returns `None` at the end of the input.
- `parse(line)`: parses a record, replacing invalid UTF-8 and lone surrogates instead of failing.
- `write(out, &message)`: writes a message and a newline, then flushes.
- `request(id, method, &params)`, `notification(method, &params)`, `response(&id, &result)` and `error(&id, code, message)`: build messages.
- `PARSE_ERROR`, `METHOD_NOT_FOUND`, `INVALID_PARAMS`, `INTERNAL_ERROR` and `RESOURCE_NOT_FOUND`: error codes.

## Example

```rust
use platform_rpc as rpc;
use serde_json::json;

let mut stdin = std::io::stdin().lock();
let mut stdout = std::io::stdout().lock();
let mut buf = Vec::new();

while let Some(line) = rpc::read_line(&mut stdin, &mut buf)? {
  let message = rpc::parse(line)?;
  let reply = match message["method"].as_str() {
    Some("ping") => rpc::response(&message["id"], &json!({})),
    _ => rpc::error(&message["id"], rpc::METHOD_NOT_FOUND, "unknown method"),
  };
  rpc::write(&mut stdout, &reply)?;
}
```
