# platform-archive

Extracts `.tar.gz` and `.zip` archives, either whole or a single file.

## API

- `extract_tar_gz(reader, dest)` and `extract_zip(reader, dest)`: extract everything into `dest`, dropping the archive's top-level folder. Entries whose path falls outside `dest` are an error.
- `extract_tar_gz_file(reader, name, dest)` and `extract_zip_file(reader, name, dest)`: write the first file called `name`, at any depth, to `dest`, which must not exist yet. A missing file is an error.

The zip functions need a reader that is also `Seek`.

## Example

```rust
use std::fs::File;
use std::path::Path;

use platform_archive as archive;

archive::extract_tar_gz(File::open("node.tar.gz")?, Path::new("node"))?;
archive::extract_zip_file(File::open("tool.zip")?, "tool.exe", Path::new("tool.exe"))?;
```
