# platform-binstore

Versioned installs of tools that ship as a single binary. Downloads are checked against a SHA-256 and installed atomically, and versions no channel points to are removed.

```text
<PORTOBELLO_HOME>/<cmd>/
  versions/<version>/<bin>[.exe]
  channels/<channel>               the version the channel points to
  default                          the default channel
```

## API

- `Store::new(cmd, bin)`: a store in `<PORTOBELLO_HOME>/<cmd>`. `Store::at(root, bin)` uses any folder.
- `Store::install(channel, &release, force)`: downloads the release if needed, points `channel` at it, and returns the channel's previous version.
- `Store::binary(version)`: the path of a version's binary, installed or not.
- `Store::channel_version(channel)` and `Store::installed_channels()`: what is installed.
- `Store::default_channel()` and `Store::set_default_channel(channel)`: the remembered channel.
- `Store::gc()`: removes unused versions. `install` already calls it.
- `Release`: the version, URL, SHA-256, optional size and `Format` (`Raw`, `TarGz` or `Zip`) of a download.
- `validate_version(version)`: checks that a version is semver and safe to use in a path or URL.

## Example

```rust
use platform_binstore::Format;
use platform_binstore::Release;
use platform_binstore::Store;

let store = Store::new("tool", "tool")?;
let release = Release {
  version: "1.2.3".to_owned(),
  url: "https://example.com/tool-1.2.3.tar.gz".to_owned(),
  sha256: "<hex SHA-256 from the release source>".to_owned(),
  size: None,
  format: Format::TarGz,
};

store.install("stable", &release, false)?;
println!("{}", store.binary(&release.version).display());
```
