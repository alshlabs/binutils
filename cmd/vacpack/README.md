# vacpack

Compresses a folder, or extracts an archive, in the format given by the file extension. `compress-tar-gz`, `extract-zip` and so on set the format, which extracting from stdin needs. `--strip-components` drops leading folders and `--path` extracts only one file or folder.

```bash
vacpack compress ./dist --output dist.tar.xz
vacpack extract dist.tar.xz --output ./out
curl -L https://example.com/a.tar.gz | vacpack extract-tar-gz --strip-components 1 --output ./a
```
