# `agent-browser` Milestones

## Completed / Current Baseline
- Detached local-only Git harness (no remotes, `verify-detached.sh` guard).
- Local-only UNIX (`0600`) + optional non-loopback (`--allow-non-loopback`) Rust recorder/scanner sidecar (`src/main.rs`, `src/recorder.rs`, `src/scanner.rs`).
- Unified ingestion routed by scope into `logs/flight_recorder.jsonl` and `logs/scopes/{replay,behavior,analysis}.jsonl` with monotonic `seq`, `ts_ms`, SHA-256, and `?scope=...&after_seq=...` incremental HTTP tailing (`127.0.0.1:9445`, wildcard CORS removed).
- Isolated Chromium Side Panel (`host/sidebar-ext/`) with Scope/Level/Manual-only controls and incremental DOM updates.
- Native Rust isolated-world CDP tap (`src/cdp.rs`) capturing `human_click` (coordinates, viewport/scroll, selector path, role, text, modifiers), `input_change` (password/CC values redacted), `key_press`, plus debounced `mouse_move`, `mouse_over`, and `scroll` in `behavior.jsonl`.
- Live external control commands over `/tmp/agent-browser-harness.sock` (`cdp_tabs`, `cdp_open`, `cdp_activate`, `cdp_close`, `cdp_navigate`, `cdp_click`, `cdp_type`, `cdp_eval`, `cdp_dom`, `cdp_screenshot`) documented in [socket-control.md](socket-control.md).

## Next Milestones (Planned)

### 1. Replay Trace Optimizer
- Analyze paired `logs/scopes/behavior.jsonl` + `logs/scopes/replay.jsonl` sessions offline.
- Prune redundant/no-op `mouse_move`, `mouse_over`, intermediate `scroll`, and superseded clicks into a minimal, deterministic replay script.
- Flag fragile selectors (`:nth-of-type`) and promote stable anchors (`#id`, `data-testid`, `aria-label`, normalized coordinates `(rx, ry)`).

### 2. Visual On-Screen Mouse Cursor & Replay Runner
- Complete new milestone: render a visible animated cursor overlay during automated/replayed actions (`Input.dispatchMouseEvent` + human-paced Bezier/easing movement interpolated from recorded `(x, y, rx, ry, ts_ms)` samples).
- Support step-by-step inspection and pause/abort in the Side Panel during replay.

### 3. Unified Rust CDP Driver
- Move `navigate`, `click`, `type`, `screenshot`, and `dom_snapshot` execution directly into the Rust `agent-browser` control plane so agent intent, browser execution receipts, and scoped logs originate from one engine.
