# EmbeddedBench

AI-First, Linux-first multi-device embedded debugging & high-order spectrum workbench.
Built strictly from `docs/EmbeddedBench-Architecture.md` (**v1.0 Frozen Baseline**).

## Stage Status

- **Stage 0 — Frozen contracts (green)**: `core-model` types/`ErrorCode`/`ObserveSummary` 1.5 KB budget/anchor alignment, `storage` DDL + `hot_tail` CRC framing, 5 primitive JSON Schemas, `pty` fixture.
- **Stage 1 — Headless AI closed loop (delivered)**: concurrent multi-port capture, dual-COM DAPLink/MicroLink aggregation, MicroLink REPL presets, probe arbitration (R/W exclusive long transactions + optional `probe-rs` backend), ELF symbol resolution & hot reload after flash, VOFA+ JustFloat dirty-frame/reset-window protection + measured `effective_hz`/`jitter_p95_us`, tiered headless session grants, `emb` CLI + `embd` Unix-socket IPC + stdio MCP server, `emb doctor`, `bench_observe`/`bench_act`/`bench_control`, AGENTS.md & `< 1.5 KB` MCP instructions.
- **Stage 2 — Hybrid storage + DuckDB (delivered)**: `.spt/` session packages with `meta.sqlite` WAL, CRC-framed `hot_tail.bin` with idempotent crash recovery, Zstd Parquet segments, `ring` whole-segment eviction / `full` disk-floor stop, 1 ms MinMax pyramid, automatic `action_log` accounting, and read-only DuckDB `bench_sql` / `emb sql` with metadata injection, Parquet views, `SamplePoint × RawEvent` ASOF JOIN and `LIMIT`/byte truncation.
- **Stage 3 — High-order spectrum DSP (delivered)**: `rustfft` PSD/STFT, fundamental + harmonic extraction, THD/SNR/SINAD/ENOB, pure-Rust biquad filter comparison, honest `SamplingQuality` gating (jittery/non-uniform streams warn and suppress fake peaks), `bench_spectrum` / `emb spectrum` with mandatory quality, and `spectral_hints` mounted into `bench_observe` under the 1.5 KB budget.

## Workspace Crates (DAG)

| Crate | Responsibility |
| :--- | :--- |
| `core-model` | Types, `ErrorCode`, `ObserveSummary`, `StateSnapshot`, alignment formula, `workspace.toml` schema, ELF symbol table (`object`) |
| `transport` | `Transport` trait, serial/`pty` backends, sysfs USB discovery & dual-COM aggregation, MicroLink REPL preset, `ProbeArbiter` R/W mutex, mock probe, feature-gated `probe-rs` backend |
| `pipeline` | Line/idle framers, KV/CSV/JSON/VOFA+ JustFloat/FireWater/COBS decoders, sampling quality tracker, RAM ring, log folding/anomaly detection, `AuthGuard`, `StateActor`, write queue, backpressure |
| `dsp` | PSD/STFT, fundamental/harmonics, THD/SNR/SINAD/ENOB, biquad filters, `SamplingQuality` gating and dominant-peak hints |
| `storage` | `.spt/` package: `meta.sqlite` WAL, CRC-framed `hot_tail.bin`, Parquet segment writers, MinMax pyramid, `ring`/`full` retention, read-only DuckDB query surface |
| `daemon` | `embd` daemon + `emb` CLI, workspace runtime, IPC, MCP server, `emb doctor`, observe/act/spectrum/sql/control |
| `gpui-app` | Thin shell stub (Stage 4); zero hardware/DB dependencies |

## Build & Test

```bash
cargo test --workspace

# Optional real probe-rs adapter (requires a debug probe to actually attach):
cargo test --workspace --all-features
```

## Quick Start

```bash
# Start the headless daemon (Unix socket only, mode 0600)
cargo run -p daemon --bin embd -- --workspace ./examples/workspace.toml

# From a project directory containing workspace.toml:
cargo run -p daemon --bin emb -- observe
cargo run -p daemon --bin emb -- spectrum --endpoint-id main_mcu.rtt --channel-id ch0 --window-sec 2 --top-n 5
cargo run -p daemon --bin emb -- spectrum --endpoint-id main_mcu.rtt --channel-id ch0 --filter-kind lowpass --filter-cutoff-hz 1000
cargo run -p daemon --bin emb -- sql "SELECT count(*) AS n FROM samples"
cargo run -p daemon --bin emb -- sql "SELECT act_id, action FROM action_log ORDER BY ts_ns"
cargo run -p daemon --bin emb -- act --device-id main_mcu --action tx --payload "help\n" --grant-tx=main_mcu
cargo run -p daemon --bin emb -- ctl scan
cargo run -p daemon --bin emb -- doctor --json

# MCP stdio server (5 primitives + embeddedbench://live-context)
cargo run -p daemon --bin embd -- --mcp --workspace ./examples/workspace.toml
```

`emb` walks upward from the current directory for the nearest `workspace.toml` and never falls back to a previous project; missing workspace returns structured `WORKSPACE_NOT_FOUND`. Headless writes require explicit `--grant-tx=<dev>` / `--grant-flash=<dev>`; unauthorized `emb act` returns `GRANT_REQUIRED` immediately.

## Notes
- Heavy dependencies (`probe-rs`) are optional (`probe-rs-backend` feature) so default builds stay fast. `duckdb` uses the crate's default `download-lib` prebuilt runtime (Parquet enabled) — no bundled C++ build is needed. `dsp` uses pure-Rust `rustfft`.
- `gpui` remains deferred to Stage 4.
- See `examples/workspace.example.toml` for a starter config covering **STM32L431** (SWD/RTT/VOFA+), **ESP32-S31** (USB-Serial/JTAG), and **WeAct Logic Analyzer V1** (`fx2lafw`).
