# platform-home

Locates the folder where a command keeps its files.

## API

- `cmd_home(name)`: returns `<PORTOBELLO_HOME>/<name>` without creating it. `PORTOBELLO_HOME` defaults to `.portobello` next to the running executable.

## Example

```rust
let dir = platform_home::cmd_home("dsh")?;
std::fs::create_dir_all(&dir)?;
```
