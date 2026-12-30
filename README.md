# `agent-browser` — Detached Visible Browser Harness (Linux)

Local-only, MCP-independent starter harness for a **visible, user-inspectable Chromium/CEF browser** controlled over a `0600` UNIX domain socket or `127.0.0.1` loopback.

- **Detached Git Policy:** Initialized via `git init` with **zero remotes** (`git remote -v` empty), `.git/hooks/pre-commit` blocking any `[remote` entry or `.github/workflows`, and `.gitignore` excluding profiles, cookies, caches, sockets, logs, and vendor binaries.
- **Core Engine Rationale:** Uses a pinned standalone Chromium/Ungoogled-Chromium (or `cef_minimal`) binary under `vendor/` for full HTML5 + CSS3 + JS / Google OAuth compatibility without linking personal browser profiles or Google sync/telemetry.

## Build & Test

```bash
cargo build --release
cargo test
./scripts/verify-detached.sh
```

## Run

1. Fetch & SHA-256 verify a pinned browser archive into `vendor/`:
   ```bash
   ./scripts/fetch-vendor.sh chromium <pinned_url> <expected_sha256>
   ```
2. Start the control plane (`0600` UNIX socket):
   ```bash
   ./target/release/agent-browser serve-unix /tmp/agent-browser-harness.sock
   ```
3. Launch the visible isolated browser (`AGENT CONTROL`):
   ```bash
   ./host/launch.sh https://example.com
   ```
