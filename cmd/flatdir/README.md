# flatdir

Moves every file below a folder to its top level, then deletes the subfolders. It lists the changes and asks first (`-y` skips the question), and changes nothing if two files would get the same name. Names are slugified (`My File.txt` becomes `my-file.txt`) unless `--no-slugify` is given.

```bash
flatdir ./photos
```
