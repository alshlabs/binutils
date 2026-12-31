# platform-self-update

Replaces the running binary with the one in its newest `<bin>-v<version>` GitHub release. Prerelease builds never update.

A package manager's package adds a text file holding the command that updates it, and `self-update` then prints that command instead of replacing the binary. The file is `../share/<bin>/managed-by` from the binary's folder, or `managed-by` beside it on Windows.

## API

- `SelfUpdateCommand`: clap arguments of the `self-update` subcommand (`--check` only reports).
- `main(bin_name, current_version, &args)`: runs the subcommand.
- `check_for_update(&options)`: returns the newer version, if there is one.
- `UpgradeOptions`: the binary's name and current version.

## Example

```rust
use clap::Parser;
use platform_self_update::SelfUpdateCommand;

#[derive(Parser)]
enum Command {
  SelfUpdate(SelfUpdateCommand),
}

match Command::parse() {
  Command::SelfUpdate(args) => {
    platform_self_update::main(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"), &args)?;
  }
}
```
