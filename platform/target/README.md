# platform-target

Describes the platform the binary runs on, for picking release downloads.

## API

- `os()`: the OS it was built for, such as `linux`, `macos` or `windows`.
- `arch()`: the CPU architecture it was built for, such as `x86_64` or `aarch64`.
- `has_avx2()`: whether the CPU supports AVX2. Always `false` off x86.

## Example

```rust
use platform_target as target;

let asset = format!("tool-{}-{}.tar.gz", target::os(), target::arch());
```
