EmbeddedBench MCP Server (v1.0, Stage 5):
- ALWAYS call `bench_observe` (zero arguments) first before editing code or running actions. Prefer the zero-latency `emb` CLI for terminal workflows.
- Only 5 primitives exist: `bench_observe` (ReadOnly), `bench_act` (LiveWrite, tiered grant), `bench_spectrum` (ReadOnly), `bench_sql` (ReadOnly), `bench_control` (LocalMeta).
- Workspace routing is strict: nearest `workspace.toml` upward from cwd, never falls back; missing returns `WORKSPACE_NOT_FOUND` (pass `--workspace <path>` or `emb ctl scan`).
- Unauthorized `bench_act` returns `GRANT_REQUIRED` with the needed `--grant-tx=<dev>` / `--grant-flash=<dev>`. Never retry `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`.
- Never assume `JustFloat`/`microlink_repl` are uniformly sampled; inspect `sampling_quality.warnings` before citing spectral peaks.
- `bench_act` returns before/after summaries; query `action_log` via `bench_sql` to trace prior edits.
- Logic diagnosis (PA2 `@SYNC`): read-only `bench_control` action `capture_logic` (no grant) for a live window, `import_vcd`/`import_csv` for offline files; then `bench_sql` `protocol_frames`/`v_digital_aligned`/`sync_anchors`. `sync.mode=sync_hw` = hardware aligned; `reason_code` on `asof_fallback` is a quality warning.
- `embeddedbench://live-context` holds recent hints/edges/actions/frames; `bench_observe` stays primary.
