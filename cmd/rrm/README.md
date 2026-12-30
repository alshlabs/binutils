# rrm

Searches a folder for files and folders by name, lists them, and deletes them after asking (`--force` skips the question). `-f` matches both, `-F` only files, `-D` only folders, and `-e` excludes a name.

```bash
rrm -f node_modules -f .DS_Store ~/Development
```
