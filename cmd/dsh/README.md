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

## Files

The release archive can be extracted into any folder, and moved later. Keep `bin` and `lib` together; to put `dsh` on your `PATH`, link to `bin/dsh` or add `bin`.

```text
bin/dsh
lib/nodejs      Node.js, npm, pnpm and the harness
```

Profiles and credentials stay in `$DSH_HOME` (by default `~/.dsh`). npm and pnpm use their default cache folders.

## Versions

`dsh` has the version of the harness it ships: `dsh-v0.4.0-rc.2` contains `@deepseek-ai/dsh@0.4.0-rc.2`. A `+1` at the end is a new release of the same harness, for example with a newer Node.js.

## Updating

There is no `self-update`. Delete the folder and extract the [latest release](https://github.com/alshlabs/binutils/releases/tag/dsh-latest) again, see [Install](../../.docs/install/README.md).

Versions up to 0.0.1 installed the harness into `$PORTOBELLO_HOME/dsh` (by default `.portobello/dsh` next to the binary), which can be deleted. If pnpm then reports an "Unexpected store location" for a profile with plugins, run `dsh portable pnpm install` in that profile's folder (`~/.dsh/profiles/<name>`) once.
