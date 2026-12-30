# platform-npm

Finds the entry script of an npm package installed globally in a `platform-nodejs` install.

## API

- `resolve_bin(node_dir, name)`: returns the path of the package's `bin` script, read from its `package.json`. When there are several, it picks the one named after the package. A path that is absolute or contains `..` is an error.

## Example

```rust
use std::path::Path;
use std::process::Command;

let node_dir = Path::new("nodejs");
let script = platform_npm::resolve_bin(node_dir, "@scope/tool")?;
Command::new(platform_nodejs::node_exe(node_dir)).arg(script).status()?;
```
