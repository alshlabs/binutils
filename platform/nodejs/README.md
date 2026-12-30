# platform-nodejs

Installs a private copy of Node.js and runs its npm, independent of any global Node.js. The Node.js archive is not checksum-verified yet.

## API

- `install(node_dir, setup)`: downloads the latest LTS, runs `setup` on the staged install, then replaces `node_dir`. If the download or `setup` fails, an existing install is untouched.
- `npm(node_dir, envs, args)`: runs npm, sending its stdout to stderr.
- `npm_output(node_dir, envs, args)`: runs npm and returns its trimmed stdout.
- `node_exe(node_dir)`, `npm_cli(node_dir)` and `modules_dir(node_dir)`: paths of the node executable, npm's entry script and the global packages.
- `path_with_bin(node_dir)`: the current `PATH` with this install first.
- `Envs`: extra environment variables for npm.

## Example

```rust
use std::process::Command;

use platform_nodejs as nodejs;

let node_dir = platform_home::cmd_home("tool")?.join("nodejs");
nodejs::install(&node_dir, |staged| {
  nodejs::npm(staged, &[], ["install", "-g", "typescript"])
})?;

Command::new(nodejs::node_exe(&node_dir)).arg("--version").status()?;
```
