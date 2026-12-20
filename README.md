# EmbeddedBench

AI-First, Linux-first multi-device embedded debugging & high-order spectrum workbench.
Built strictly from `docs/EmbeddedBench-Architecture.md` (**v1.0 Frozen Baseline**).

## Stage Status

- **Stage 0 — Frozen contracts (green)**: `core-model` types/`ErrorCode`/`ObserveSummary` 1.5 KB budget/anchor alignment, `storage` DDL + `hot_tail` CRC framing, 5 primitive JSON Schemas, `pty` fixture.
- **Stage 1 — Headless AI closed loop (delivered)**: concurrent multi-port capture, dual-COM DAPLink/MicroLink aggregation, MicroLink REPL presets, probe arbitration (R/W exclusive long transactions + optional `probe-rs` backend), ELF symbol resolution & hot reload after flash, VOFA+ JustFloat dirty-frame/reset-window protection + measured `effective_hz`/`jitter_p95_us`, tiered headless session grants, `emb` CLI + `embd` Unix-socket IPC + stdio MCP server, `emb doctor`, `bench_observe`/`bench_act`/`bench_control`, AGENTS.md & `< 1.5 KB` MCP instructions.

## Workspace Crates (DAG)

| Crate | Responsibility |
| :--- | :--- |
| `core-model` | Types, `ErrorCode`, `ObserveSummary`, `StateSnapshot`, alignment formula, `workspace.toml` schema, ELF symbol table (`object`) |
| `transport` | `Transport` trait, serial/`pty` backends, sysfs USB discovery & dual-COM aggregation, MicroLink REPL preset, `ProbeArbiter` R/W mutex, mock probe, feature-gated `probe-rs` backend |
| `pipeline` | Line/idle framers, KV/CSV/JSON/VOFA+ JustFloat/FireWater/COBS decoders, sampling quality tracker, RAM ring, log folding/anomaly detection, `AuthGuard`, `StateActor`, write queue, backpressure |
| `dsp` | `SpectrumEngine` types & `SamplingQuality` evaluation (Stage 3) |
| `storage` | `meta.sqlite` WAL schema (`action_log`, `digital_signal_map`), `hot_tail.bin` CRC32 framing, `ring`/`full` policy (Stage 2 expansion) |
| `daemon` | `embd` daemon + `emb` CLI, workspace runtime, IPC, MCP server, `emb doctor`, observe/act/control |
| `gpui-app` | Thin shell stub (Stage 4); zero hardware/DB dependencies |

## Build & Test

```bash
cargo test --workspace

# Optional real probe-rs adapter (requires a debug probe to actually attach):
cargo test --workspace --all-features
```

## Quick Start (Stage 1)

```bash
# Start the headless daemon (Unix socket only, mode 0600)
cargo run -p daemon --bin embd -- --workspace ./examples/workspace.toml

# From a project directory containing workspace.toml:
cargo run -p daemon --bin emb -- observe
cargo run -p daemon --bin emb -- act --device-id main_mcu --action tx --payload "help\n" --grant-tx=main_mcu
cargo run -p daemon --bin emb -- ctl scan
cargo run -p daemon --bin emb -- doctor --json

# MCP stdio server (5 primitives + embeddedbench://live-context)
cargo run -p daemon --bin embd -- --mcp --workspace ./examples/workspace.toml
```

`emb` walks upward from the current directory for the nearest `workspace.toml` and never falls back to a previous project; missing workspace returns structured `WORKSPACE_NOT_FOUND`. Headless writes require explicit `--grant-tx=<dev>` / `--grant-flash=<dev>`; unauthorized `emb act` returns `GRANT_REQUIRED` immediately.

## Notes
- Heavy dependencies (`probe-rs`) are optional (`probe-rs-backend` feature) so default builds stay fast; `duckdb` and `gpui` remain deferred to Stages 2–4.
- See `examples/workspace.example.toml` for a starter config covering **STM32L431** (SWD/RTT/VOFA+), **ESP32-S31** (USB-Serial/JTAG), and **WeAct Logic Analyzer V1** (`fx2lafw`).
