# EmbeddedBench Agent Instructions

Before modifying firmware or guessing hardware state:
1. Run `emb observe` (zero arguments) first to inspect active devices, notes, anomalies, and recent folded logs. Full CLI workflow: `skills/probebench/SKILL.md`.
2. When running `emb act`, always specify explicit session grants (`--grant-tx=<dev>` or `--grant-flash=<dev>`). Never loop/retry on `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`.
3. Never assume `JustFloat` or `microlink_repl` streams are uniformly sampled; inspect `sampling_quality.warnings` before citing spectral peaks.
4. For multi-turn hypotheses, inspect `action_log` via `emb sql` before repeating an experiment.
5. If `emb` returns `WORKSPACE_NOT_FOUND`, ask for or pass `--workspace <path>`; never assume a previous project.
6. `emb` walks upward from cwd for the nearest `workspace.toml` and never silently falls back to a previously active project. Run `emb doctor` if ports or probes are missing.
7. Headless human overrides: `emb ctl lock|unlock` and `emb ctl pause --device-id D [--port-id P]` / `resume ...`. Never retry `LOCKED_BY_HUMAN` or `PAUSED_BY_HUMAN`; ask the human to unlock/resume.
8. Write hardware facts and expected values into `device.note` in `workspace.toml` (`wiring + protocol mode + expected frequency/level`) so AI can compare measured values against expectations.
9. Prefer preset DuckDB views (`v_channel_stats`, `v_frame_pins`, `v_recent_anomalies`, `v_diag_summary`) before writing custom SQL.
