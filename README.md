# EmbeddedBench (Stage 0 Scaffold)

AI-First, Linux-first multi-device embedded debugging & high-order spectrum workbench.
Scaffolded strictly from `docs/EmbeddedBench-Architecture.md` (**v1.0 Frozen Baseline**).

## Workspace Crates (DAG)

| Crate | Stage 0 Status | Responsibility |
| :--- | :--- | :--- |
| `core-model` | Frozen contracts + unit tests | Types, `ErrorCode`, `ObserveSummary` (1.5 KB budget), `StateSnapshot`, anchor-centered alignment formula |
| `transport` | Trait + stub | Serial / dual-COM DAPLink / MicroLink / `probe-rs` R/W exclusion traits & `pty` fixture interface |
| `pipeline` | Traits + reference impl + unit tests | `VOFA+ JustFloat` dirty-frame validator, `AuthGuard` (`人 > AI`), `StateActor` |
| `dsp` | Trait + types | `SpectrumEngine`, `SamplingQuality` evaluation & `SpectralHints` |
| `storage` | DDL + `hot_tail` codec + unit tests | `meta.sqlite` WAL schema (`action_log`, `digital_signal_map`), CRC32 + `segment_seq` record framing, `ring`/`full` policy |
| `daemon` | Traits + schemas + CLI spec | `LogicCaptureBackend` (`SigrokCliBackend` stub), 5-primitive JSON Schemas, `emb` CLI entrypoint skeleton |
| `gpui-app` | Thin shell stub | Intentionally holds zero hardware/DB dependencies |

## Quick Verification

```bash
cargo test --workspace
```

## Notes
- Heavy OS/hardware dependencies (`probe-rs`, `serialport`, `duckdb`, `gpui`, `gpui-component`, `rustfft`, `object`) are intentionally deferred to Stage 1–5 so Stage 0 contract tests compile quickly without native C toolchains.
- See `examples/workspace.example.toml` for a starter config covering **STM32L431** (SWD/RTT/VOFA+), **ESP32-S31** (USB-Serial/JTAG), and **WeAct Logic Analyzer V1** (`fx2lafw`).
