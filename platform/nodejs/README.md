# platform-nodejs

Paths inside a private copy of Node.js, independent of any global Node.js.

## API

- `node_exe(node_dir)`, `npm_cli(node_dir)` and `modules_dir(node_dir)`: paths of the node executable, npm's entry script and the global packages.
- `path_with_bin(node_dir)`: the current `PATH` with this install first.

## Example

```rust
use std::path::Path;
use std::process::Command;

use platform_nodejs as nodejs;

let node_dir = Path::new("lib/nodejs");
Command::new(nodejs::node_exe(node_dir))
  .arg("--version")
  .env("PATH", nodejs::path_with_bin(node_dir)?)
  .status()?;
```
