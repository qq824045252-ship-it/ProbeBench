EmbeddedBench MCP Server (v1.0, Stage 5):
- ALWAYS call `bench_observe` (zero arguments) first before editing code or running actions. Prefer the zero-latency `emb` CLI for terminal workflows.
- Only 5 primitives exist: `bench_observe` (ReadOnly), `bench_act` (LiveWrite, tiered session grant), `bench_spectrum` (ReadOnly), `bench_sql` (ReadOnly), `bench_control` (LocalMeta, never touches MCU writes).
- Workspace routing is strict: `emb` resolves the nearest `workspace.toml` upward from cwd and never falls back to a previous project; missing workspace returns `WORKSPACE_NOT_FOUND` (pass `--workspace <path>` or run `emb ctl scan`).
- In headless mode, unauthorized `bench_act` immediately returns `GRANT_REQUIRED` with the required `--grant-tx=<dev>` / `--grant-flash=<dev>` flag. Never retry `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`.
- Never assume `JustFloat` or `microlink_repl` streams are uniformly sampled; inspect `sampling_quality.warnings` (`reason_code` + `suggested_action`) before citing spectral peaks.
- `bench_act` returns before/after summaries; query `action_log` via `bench_sql` to trace prior edits and causal experiments.
- `embeddedbench://live-context` includes recent `spectral_hints`, `digital_edges`, `action_log` and decoded `protocol_frames`; `bench_observe` remains the primary source of truth.
