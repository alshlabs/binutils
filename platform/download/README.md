# platform-download

Blocking HTTP downloads. There is no overall timeout, so large files on slow connections can finish. Callers verify checksums themselves.

## API

- `get(url)`: GETs `url` and returns the `reqwest` blocking `Response`. A non-success status is an error.
- `github_get(url)`: the same, with an error that explains GitHub's rate limit on a 403 or 429.

## Example

```rust
use std::fs::File;

use platform_download as download;

let mut response = download::get("https://example.com/tool.tar.gz")?;
std::io::copy(&mut response, &mut File::create("tool.tar.gz")?)?;
```
