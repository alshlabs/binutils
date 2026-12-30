# DeepSeek Harness (`dsh`)

[DeepSeek Harness](https://www.npmjs.com/package/@deepseek-ai/dsh) (`@deepseek-ai/dsh`), bundled with its own Node.js, npm and pnpm. Nothing is downloaded when it runs.

Every argument is forwarded to the harness:

```bash
dsh web               # start dsh's web UI
dsh headless "task"
```

## Bundled tools

```bash
dsh portable node ...            # run dsh's bundled node
dsh portable npm ...             # run dsh's bundled npm
dsh portable pnpm ...            # run dsh's bundled pnpm
```

## Not included

The LibreOffice engine is left out to save about 250 MB, so the harness can't render, convert or recalculate Word, Excel and PowerPoint files. Source maps, TypeScript declarations and Node.js's C++ headers are left out too.

## Files

The release archive can be extracted into any folder, and moved later. Keep `bin` and `lib` together; to put `dsh` on your `PATH`, link to `bin/dsh` or add `bin`.

```text
bin/dsh
lib/nodejs      Node.js, npm, pnpm and the harness
```

Profiles and credentials stay in `$DSH_HOME` (by default `~/.dsh`). npm and pnpm use their default cache folders.

## Versions

`dsh` releases have their own version, separate from the harness's. `dsh --version` prints the version of the harness.

## Updating

There is no `self-update`. Delete the folder and extract the [latest release](https://github.com/alshlabs/binutils/releases/tag/dsh-latest) again, see [Install](../../.docs/install/README.md).

Older versions installed the harness into `$PORTOBELLO_HOME/dsh` (by default `.portobello/dsh` next to the binary), which can be deleted. If pnpm then reports an "Unexpected store location" for a profile with plugins, run `dsh portable pnpm install` in that profile's folder (`~/.dsh/profiles/<name>`) once.
