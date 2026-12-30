# platform-exec

Hands the current process over to another command.

## API

- `exec(&mut command)`: returns only on failure. On Unix it replaces the process. On Windows, which has no `exec`, it runs a child and exits with its code.

## Example

```rust
use std::process::Command;

platform_exec::exec(Command::new("node").arg("--version"))?;
```
