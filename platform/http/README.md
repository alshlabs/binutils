# platform-http

A small blocking web server for pages that only this machine can open. It answers `GET` requests whose `Host` is `localhost` or `127.0.0.1`, so that websites can't read what it serves.

## API

- `serve(&listener, name, respond)`: answers requests until the process ends, each on its own thread. `respond` gets the path with its query and returns a `Response`. Errors are printed to stderr after `name`.
- `Response::ok(content_type, body)` and `Response::error(status, message)`: build responses.
- `HTML`, `CSS`, `JS`, `JSON` and `TEXT`: content types.
- `HTM_PREACT`: [Preact](https://github.com/preactjs/preact) with its hooks and [htm](https://github.com/developit/htm), as one JavaScript module.

## Example

```rust
use std::net::Ipv4Addr;
use std::net::TcpListener;

use platform_http::HTML;
use platform_http::Response;
use platform_http::serve;

let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 8080))?;
serve(&listener, "my-tool", |target| match target {
  "/" => Response::ok(HTML, "<h1>Hello</h1>"),
  _ => Response::error("404 Not Found", "Not found"),
});
```

## License

MIT. `vendor` holds Preact (MIT) and htm (Apache-2.0), with their licenses.
