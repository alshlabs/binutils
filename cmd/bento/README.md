# bento

An HTTP server with a web page, which says "Hello World" for now.

```bash
bento serve
```

It listens on <http://127.0.0.1:8080>, reachable from this machine only. Stop it with `Ctrl+C`.

`GET /api/healthy/live` answers `{"status":"healthy"}` while the server runs.

To update in place, run `bento self-update`.

## Web files

The page is the files in [`src/cmd/serve/web`](src/cmd/serve/web), written in TypeScript with [Preact](https://preactjs.com). There is no bundler: the server transpiles `.ts`, `.tsx` and `.scss` files on request. Unknown paths get `index.html`. Every file in the folder is public.

Release builds embed the files. Debug builds read them from the source folder on each request, so a browser refresh shows a change.

Libraries come from [`vendor/web`](../../vendor/web), shared by all commands, and are served at `/vendor/<library>@<version>/`. To use one, add it to `VENDORED` in `src/cmd/serve/handlers/vendor_files_get.rs`, which embeds it in the binary, to the import map of `index.html`, and to `devDependencies` in the root `package.json` for its types.

Check types and format, in `cmd/bento`:

```bash
npm install
just typecheck
just format
```

## License

MIT. It includes [Preact](https://github.com/preactjs/preact) (MIT), with its license in `vendor/web`.
