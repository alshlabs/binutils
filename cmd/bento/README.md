# bento

An HTTP server with a web page, which says "Hello World" for now.

```bash
bento serve
```

It listens on <http://127.0.0.1:8080>, reachable from this machine only. Stop it with `Ctrl+C`.

To update in place, run `bento self-update`.

## Web files

The page is the files in [`src/cmd/serve/web`](src/cmd/serve/web), written in TypeScript with [Preact](https://preactjs.com). There is no bundler: the server transpiles `.ts`, `.tsx` and `.scss` files on request. Unknown paths get `index.html`. Every file in the folder is public.

Release builds embed the files. Debug builds read them from the source folder on each request, so a browser refresh shows a change.

Libraries are pre-bundled ES modules in `vendor/<library>@<version>`, mapped in the import map of `index.html`. Their names end in the first 8 hex digits of the SHA-256 of their content, as browsers keep them for a year: rename a file when its content changes.

Check types and format, in `cmd/bento`:

```bash
npm install
npm run typecheck
npm run format
```

## License

MIT. It includes [Preact](https://github.com/preactjs/preact) (MIT), with its license in `src/cmd/serve/web/vendor`.
