# `cmd/agent-browser`

Entrypoint docs for the Rust control plane (`src/main.rs` -> `target/release/agent-browser`).

- `serve-unix [socket_path]` — binds a `0600` UNIX socket (`/tmp/agent-browser-harness.sock`)
- `serve-tcp [127.0.0.1:port]` — binds loopback-only (`0.0.0.0` rejected at startup)
- `scan <snippet>` — runs `scanner::scan_js_or_dom` offline
