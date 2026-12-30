# `scanner/` & `recorder/`

- **Scanner (`src/scanner.rs`):** Detects `atob(`, `fromCharCode(`, `eval(`, `new Function(`, dynamic `<script>` / `<iframe>` insertion, `document.write(`, and cross-origin outbound targets before returning metadata envelopes to an agent.
- **Recorder (`src/recorder.rs`):** Appends tamper-evident SHA-256 hashes + timestamps (`trust: "untrusted_data"`) to `logs/flight_recorder.jsonl` with `sync_data()`.
