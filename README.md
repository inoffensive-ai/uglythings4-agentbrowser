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
2. Start the unified control plane + visible isolated browser (fresh timestamped session log; closes together when you close either):
   ```bash
   ./target/release/agent-browser up https://example.com
   ```
   *(Or pass `--keep-alive` to `serve-unix` if you want `:9445` / the socket to stay up across browser restarts, creating a new timestamped session log on each reconnect.)*

See [socket-control.md](socket-control.md) for the external control socket protocol, live `cdp_*` commands, scoped logs, and HTTP incremental tailing, and [MILESTONES.md](MILESTONES.md) for planned replay optimization and visual cursor milestones.
