# EmbeddedBench

AI-First, Linux-first multi-device embedded debugging & high-order spectrum workbench.
Built strictly from `docs/EmbeddedBench-Architecture.md` (**v1.0 Frozen Baseline**).

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

## Stage Status

- **Stage 0 — Frozen contracts (green)**: `core-model` types/`ErrorCode`/`ObserveSummary` 1.5 KB budget/anchor alignment, `storage` DDL + `hot_tail` CRC framing, `pty` fixture.
- **Stage 1 — Headless AI closed loop (delivered)**: concurrent multi-port capture, dual-COM DAPLink/MicroLink aggregation, MicroLink REPL presets, probe arbitration (R/W exclusive long transactions + optional `probe-rs` backend), ELF symbol resolution & hot reload after flash, VOFA+ JustFloat dirty-frame/reset-window protection + measured `effective_hz`/`jitter_p95_us`, tiered headless session grants, `emb` CLI + `embd` Unix-socket IPC, `emb doctor`, `emb observe`/`emb act`/`emb ctl`, AGENTS.md & `skills/probebench/SKILL.md`.
- **Stage 2 — Hybrid storage + DuckDB (delivered)**: `.spt/` session packages with `meta.sqlite` WAL, CRC-framed `hot_tail.bin` with idempotent crash recovery, Zstd Parquet segments, `ring` whole-segment eviction / `full` disk-floor stop, 1 ms MinMax pyramid, automatic `action_log` accounting, and read-only DuckDB `emb sql` with metadata injection, Parquet views, `SamplePoint × RawEvent` ASOF JOIN and `LIMIT`/byte truncation.
- **Stage 3 — High-order spectrum DSP (delivered)**: `rustfft` PSD/STFT, fundamental + harmonic extraction, THD/SNR/SINAD/ENOB, pure-Rust biquad filter comparison, honest `SamplingQuality` gating (jittery/non-uniform streams warn and suppress fake peaks), `emb spectrum` with mandatory quality, and `spectral_hints` mounted into `emb observe` under the 1.5 KB budget.
- **Stage 4 — GPUI cockpit (deferred/skipped)**: GUI is intentionally omitted for this AI-first headless tool; daemon-side human lock, annotations and tiered grants remain available without GPUI via `emb ctl lock|unlock|pause|resume`.
- **Stage 5 — Logic analyzer linkage + alignment (software closed loop delivered)**: offline `.vcd`/`.csv` import with anchor/offset/scale alignment and `digital_signal_map`, pure-Rust SPI/I2C/UART protocol decoders, pluggable `LogicCaptureBackend` + `SigrokCliBackend`, `emb act --with-logic`, `digital_edges` in `emb observe`, `protocol_frames` in DuckDB, `v_digital_aligned` ASOF JOIN, and `live_context` IPC summaries. Real fx2lafw analyzer verified on STM32H743 at 24 MHz (PA2 sync `sync_hw`, 5 anchors, max residual ~0.02 us; 421 UART frames decoded). `emb ctl capture-logic` provides a read-only live logic window (no grant); `@SYNC` anchors are persisted in `meta.sqlite` (`sync_anchors`) so offline re-alignment still works after a daemon restart.

## Workspace Crates (DAG)

| Crate | Responsibility |
| :--- | :--- |
| `core-model` | Types, `ErrorCode`, `ObserveSummary`, `StateSnapshot`, alignment formula, `workspace.toml` schema, ELF symbol table (`object`) |
| `transport` | `Transport` trait, serial/`pty` backends, sysfs USB discovery & dual-COM aggregation, MicroLink REPL preset, `ProbeArbiter` R/W mutex, mock probe, feature-gated `probe-rs` backend |
| `pipeline` | Line/idle framers, KV/CSV/JSON/VOFA+ JustFloat/FireWater/COBS decoders, SPI/I2C/UART logic decoders, sampling quality tracker, RAM ring, log folding/anomaly detection, `AuthGuard`, `StateActor`, write queue, backpressure |
| `dsp` | PSD/STFT, fundamental/harmonics, THD/SNR/SINAD/ENOB, biquad filters, `SamplingQuality` gating and dominant-peak hints |
| `storage` | `.spt/` package: `meta.sqlite` WAL, CRC-framed `hot_tail.bin`, Parquet segment writers (samples/events/digital), VCD/CSV digital import + alignment, MinMax pyramid, `ring`/`full` retention, read-only DuckDB query surface |
| `daemon` | `embd` daemon + `emb` CLI, workspace runtime, IPC, `emb doctor`, logic capture backend, observe/act/spectrum/sql/control/live-context |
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
cargo run -p daemon --bin emb -- act --device-id main_mcu --action tx --payload "help\n" --grant-tx=main_mcu --with-logic
cargo run -p daemon --bin emb -- ctl capture-logic --device-id main_mcu [--duration-ms 900] [--sample-rate-hz 24000000]
cargo run -p daemon --bin emb -- ctl import-vcd --file capture.vcd --device-id main_mcu --anchor-ns 0 --time-offset-ns 1000000
cargo run -p daemon --bin emb -- ctl import-csv --file capture.csv --device-id main_mcu
cargo run -p daemon --bin emb -- ctl lock
cargo run -p daemon --bin emb -- ctl pause --device-id main_mcu --port-id uart
cargo run -p daemon --bin emb -- ctl resume --device-id main_mcu --port-id uart
cargo run -p daemon --bin emb -- ctl unlock
cargo run -p daemon --bin emb -- ctl scan
cargo run -p daemon --bin emb -- doctor --json
```

`emb` walks upward from the current directory for the nearest `workspace.toml` and never falls back to a previous project; missing workspace returns structured `WORKSPACE_NOT_FOUND`. Headless writes require explicit `--grant-tx=<dev>` / `--grant-flash=<dev>`; unauthorized `emb act` returns `GRANT_REQUIRED` immediately.

## Deployment (headless)

```bash
# Builds release binaries, installs emb/embd to ~/.local/bin,
# libduckdb.so to ~/.local/lib/embeddedbench, the systemd user unit and the
# probebench skill to ~/.local/share/embeddedbench/skills/probebench
# (symlinked into ~/.agents/skills and ~/.claude/skills when present):
# (builds with --features probe-rs-backend so real SWD flash/reset/RTT work)
./scripts/install-headless.sh
systemctl --user daemon-reload
systemctl --user enable --now embd
```

`emb`/`embd` dynamically link `libduckdb.so` and are built with rpath `$ORIGIN/../lib/embeddedbench`, so binaries installed by `scripts/install-headless.sh` run directly without `LD_LIBRARY_PATH`. `cargo run` sets the loader path automatically; when running `target/debug` binaries directly outside cargo, export `LD_LIBRARY_PATH=$HOME/.local/lib/embeddedbench`. The daemon listens on `$XDG_RUNTIME_DIR/embeddedbench/embd.sock` by default; override with `--socket` or `EMB_SOCKET`.

Headless human override: `emb ctl lock|unlock` toggles `LOCKED_BY_HUMAN`; `emb ctl pause --device-id D [--port-id P]` / `resume ...` toggles `PAUSED_BY_HUMAN`.

## Notes
- Heavy dependencies (`probe-rs`) are optional (`probe-rs-backend` feature) so default builds stay fast. `duckdb` uses the crate's default `download-lib` prebuilt runtime (Parquet enabled) — no bundled C++ build is needed. `dsp` uses pure-Rust `rustfft`.
- `gpui` remains an empty stub (GUI skipped).
- Logic capture works with `[logic_capture] backend = "sigrok-cli"`; set optional `binary = "/path/to/sigrok-cli"` (or a mock/fake CLI) and `duration_ms` for deterministic tests. Offline `.vcd`/`.csv` import and pure-Rust protocol decoding work without any analyzer hardware.
- `--with-logic` holds a workspace-level capture lock: a second overlapping capture returns `PROBE_BUSY` ("logic analyzer is busy") instead of racing two `sigrok-cli` processes. Temp VCD/stderr files under `.spt/logic_tmp/` are removed by a Drop guard even when the action itself fails.
- `parse_vcd` streams tokens instead of materializing a full token vector, and VCD/CSV import/capture text above `MAX_VCD_BYTES` (256 MiB) is rejected with a structured `PROBE_BUSY` error before reading it into memory.
- `emb doctor` additionally reports `logic_capture_device` (does `sigrok-cli --scan` actually see an analyzer), `probe_rs_backend` (whether the running binary was built with the feature), and `debug_probe` (probe-rs probe count). The `serial_group` check is `ok` when udev/ACL rules already grant read/write access to every discovered serial port, even if the user is not in `uucp`/`dialout`.
- Optional rolling logic capture: set `[logic_capture] auto_capture_interval_ms = 1000` (with `duration_ms`) to run a background watch loop that captures and ingests windows continuously. `emb observe` / `emb sql` then see fresh digital edges and decoded frames without an explicit `capture_logic` call; explicit captures pause the watch and take priority (a concurrent explicit capture still returns `PROBE_BUSY`). `observe.logic_watch` reports the watch interval, duration, capture count and last capture timestamp.
- AI orientation in `emb observe`: `sync` reports hardware-alignment health (`sync_hw` vs `asof_fallback` + `reason_code`), and `history` reports persisted `.spt` totals (`protocol_frames`, `sync_anchors`, `action_log`, `segments`, `last_ts_ns`, `ring_empty`) so an AI knows to query `emb sql` after a daemon restart instead of assuming the session is new. `emb sql` exposes `v_diag_summary` (one-row counts/latest timestamps), `v_channel_stats` (per-channel count/min/max/avg/rms/est_hz), `v_recent_anomalies` (gaps + actions + flagged frames) and `v_frame_pins` (decoded protocol frames joined with aligned pin levels); its in-memory DuckDB snapshot is cached until `meta.sqlite` changes (`total_changes`/`PRAGMA data_version`). `emb act` requires explicit `--grant-tx=<dev>` / `--grant-flash=<dev>` session flags; grants are never accepted from tool arguments.
- Numeric CSV rows are treated as samples (not folded into `observe.logs`); duplicate arrival timestamps from buffered reads are collapsed before jitter estimation so a startup burst does not trigger false `HIGH_JITTER` warnings.
- `scripts/eval_faults.py --workspace <workspace.toml>` verifies the offline `.spt` diagnostic surface (`emb observe` budget/history, the four preset SQL views, `emb spectrum` `source=spt` fallback, and `emb export`).
- Hardware sync alignment is implemented (`pipeline::sync_align`): RTT `@SYNC seq=... us=...` anchors are parsed from live logs, wide/narrow 4-beat sync pulses are matched, and an OLS fit calibrates the logic capture timeline to MCU microseconds. The sync channel is selected by name (any channel whose name contains `SYNC`; fallback to `D7`), so both `channels = "...D7=SYNC"` and the current STM32H743 wiring `channels = "D1=UART_TX,D2=SYNC"` work. `import-vcd` / `import-csv` / `--with-logic` accept `sample_rate_hz` (defaults to `[logic_capture] sample_rate_hz`), report `sync: {mode: "sync_hw"|"asof_fallback", residual_us, ...}` and automatically remap digital transitions when the residual is `< 1 us`; `emb observe` surfaces `sync_mode`/`sync_residual_us` on digital edges and falls back to `ASOF JOIN` with structured reason codes (`NO_SYNC_PULSE` / `INSUFFICIENT_ANCHORS` / `SYNC_PHASE_MISMATCH` / `RESIDUAL_EXCEEDED`) otherwise. Real-hardware verification on STM32H743 + WeAct fx2lafw at 24 MHz: `sync.mode = sync_hw`, 5 anchors matched, max residual ~0.02 us, 421 UART frames decoded. Note: this libsigrok/fx2lafw build mis-maps inputs when `sigrok-cli --channels D1,D2` (or `D1=NAME`) is used (one-channel shift), so EmbeddedBench captures all 8 channels and applies the workspace channel map during VCD parsing instead.
- Offline-friendly observe/spectrum/export: `observe.hardware` reports `online|offline`; when hardware is offline the `offline_hint` points to persisted `.spt` history, `PORT ...: Offline` anomalies are suppressed, and device `logs` fall back to the last raw event lines from `.spt/segments/events_*.parquet`. `emb spectrum` automatically falls back to the latest persisted `.spt` Parquet samples when the RAM ring has < 8 samples (recomputing `effective_hz`/`jitter_p95_us` with full `SamplingQuality` gating and reporting `source: "ring" | "spt"`), and dynamic CSV/KV channels are resolved via `meta.sqlite` `channels`.
- Streaming export: `emb export --table samples|events|frames --format csv|jsonl [--out FILE]` streams directly from `.spt` Parquet/SQLite to a file (or `.spt/exports/<table>.<format>`), bypassing the 64 KB `emb sql` response cap for MyPlot/external scripts.
- SPI decoding supports CPOL/CPHA modes 0..3 via `[logic_capture] spi_mode` or per-import `spi_mode` (mode 1/2 sample on falling SCLK edges for DAC8563-style latches, mode 3 on rising for AD7789), plus captures that start with CS already low. `sync_anchors` persists `host_ts_ns` and fitting uses only the most recent window (<=300 anchors, reset-aware) so historical anchors cannot slow or skew hardware alignment; `v_frame_pins` uses a native DuckDB `ASOF LEFT JOIN`.
- Daemon realtime path is stress-tested at 200k samples/s ingest (hot-tail + Parquet + MinMax + SQL query).
- `emb sql` runs in a sandboxed in-memory DuckDB: external access disabled, only `.spt/segments/` allowed for Parquet views/absolute reads, extension auto-install/autoload disabled, and `lock_configuration=true` before user SQL (no keyword blacklist false positives).
- See `examples/workspace.example.toml` for a starter config covering **STM32L431** (SWD/RTT/VOFA+), **ESP32-S31** (USB-Serial/JTAG), and **WeAct Logic Analyzer V1** (`fx2lafw`).

## License

EmbeddedBench is open source software released under the [MIT License](LICENSE).
