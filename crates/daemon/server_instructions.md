EmbeddedBench MCP Server (v1.0, Stage 1):
- ALWAYS call `bench_observe` (zero arguments) first before editing code or running actions. Prefer the zero-latency `emb` CLI for terminal workflows.
- Only 5 primitives exist: `bench_observe` (ReadOnly), `bench_act` (LiveWrite, tiered session grant), `bench_spectrum` (ReadOnly, Stage 3), `bench_sql` (ReadOnly, Stage 2), `bench_control` (LocalMeta, never touches MCU writes).
- Workspace routing is strict: `emb` resolves the nearest `workspace.toml` upward from cwd and never falls back to a previous project; missing workspace returns `WORKSPACE_NOT_FOUND` (pass `--workspace <path>` or run `emb ctl scan`).
- In headless mode, unauthorized `bench_act` immediately returns `GRANT_REQUIRED` with the required `--grant-tx=<dev>` / `--grant-flash=<dev>` flag. Never retry `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`.
- Never assume `JustFloat` or `microlink_repl` streams are uniformly sampled; inspect `sampling_quality.warnings` (`reason_code` + `suggested_action`) before citing spectral peaks.
- `bench_act` returns before/after summaries; query `action_log` via `bench_sql` (Stage 2) to trace prior edits and causal experiments.
- `embeddedbench://live-context` is an auxiliary reference resource; `bench_observe` is the primary source of truth.
