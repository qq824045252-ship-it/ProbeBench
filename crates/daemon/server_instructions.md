EmbeddedBench MCP Server (v1.0, Stage 5):
- ALWAYS call `bench_observe` (zero args) first before editing code or acting. Prefer `emb` CLI.
- 5 primitives: bench_observe(ReadOnly), bench_act(LiveWrite, grant), bench_spectrum(ReadOnly), bench_sql(ReadOnly), bench_control(LocalMeta).
- Workspace routing is strict (nearest workspace.toml upward, no fallback); missing=`WORKSPACE_NOT_FOUND` (pass `--workspace` or `emb ctl scan`).
- Unauthorized `bench_act` returns `GRANT_REQUIRED` with `--grant-tx=<dev>` / `--grant-flash=<dev>`; grants come only from operator flags. Never retry `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`.
- `bench_control` pause/resume yields/reconnects serial ports; `export` streams CSV/JSONL past the 64KB SQL cap.
- Never trust `JustFloat`/`microlink_repl` as uniform; check `sampling_quality.warnings` before citing peaks.
- `observe.devices[].ports` exposes `rx_bytes`/`parsed_samples`/`dropped_frames` to separate wiring vs parser issues; `observe.hardware=offline` + `history`/`offline_hint` → use `bench_sql`/`bench_spectrum`(source=spt)/`export`.
- Logic (PA2 `@SYNC`): `capture_logic`/`import_vcd`; `sync.mode=sync_hw`=aligned.
- SQL recipes (`bench_sql`):
  1) `SELECT * FROM v_channel_stats`
  2) `SELECT * FROM v_frame_pins ORDER BY ts_ns DESC LIMIT 30`
  3) `SELECT * FROM v_recent_anomalies LIMIT 30`
