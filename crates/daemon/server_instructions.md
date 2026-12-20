EmbeddedBench MCP Server (v1.0):
- ALWAYS call `bench_observe` (zero arguments) first before editing code or running actions.
- Only 5 primitives exist: `bench_observe` (read), `bench_act` (write, needs session grant), `bench_spectrum` (read), `bench_sql` (read), `bench_control` (local metadata).
- In headless mode, unauthorized `bench_act` immediately returns `GRANT_REQUIRED` with the required flag. Never retry `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`.
- Respect `sampling_quality.warnings` (`reason_code` + `suggested_action`) before interpreting FFT peaks.
- Query `action_log` via `bench_sql` to trace prior parameter edits and before/after summaries.
