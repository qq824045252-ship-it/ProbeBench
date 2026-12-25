---
name: probebench
description: EmbeddedBench headless hardware debugging via the `emb` CLI (observe, sql, spectrum, export, ctl, act). Use when inspecting an embedded board, decoding logic captures, or diagnosing firmware behavior with EmbeddedBench.
---

# EmbeddedBench (`emb` CLI)

`emb` talks to the local `embd` daemon over a Unix socket, walks upward from cwd
for the nearest `workspace.toml` (never falls back), and prints usage for any
`emb <subcommand> --help`.

## 1. Start with `emb observe`

Always call `emb observe` (zero args) before editing firmware or acting. It
returns a `< 1.5 KB` snapshot: devices, notes, anomalies, folded logs, sync
health, `logic_watch`, and persisted `.spt` `history`.
- `devices[].ports` exposes live counters (`rx_bytes`, `parsed_samples`,
  `dropped_frames`, `last_rx_age_ms`): `rx_bytes == 0` = wiring/port issue;
  `rx_bytes > 0` with `dropped_frames > 0` = parser/framing mismatch.
- `hardware: "offline"` + `offline_hint` + `history` = board disconnected but
  `.spt` history still queryable via `emb sql`, `emb spectrum` (falls back to
  `.spt`, `source: "spt"`), and `emb export`.
- `sync.mode = "sync_hw"` = hardware-aligned; `asof_fallback` is a warning.
  Sync needs only the SYNC wire (`PA2->D2=SYNC`) + GND: the line is
  self-describing (40 us preamble + 32-bit MCU `us` as 5/20 us widths, 20 us
  gaps), no `UART_TX` or RTT needed. Legacy 4-beat firmware falls back to
  same-capture UART `@SYNC` anchors, then persisted ring/meta;
  `RESIDUAL_EXCEEDED` usually means stale anchors from an older boot, not
  wiring. Priority: SYNC frames > UART > history.

## 2. Query with `emb sql` (preset views first)

```bash
emb sql "SELECT * FROM v_channel_stats"            # count/min/max/avg/rms/est_hz
emb sql "SELECT * FROM v_frame_pins ORDER BY ts_ns DESC LIMIT 30"  # frames + pins
emb sql "SELECT * FROM v_recent_anomalies LIMIT 30" # gaps + actions + flagged frames
emb sql "SELECT * FROM v_diag_summary"             # one-row counts/latest timestamps
```

Results are capped at 64 KB; use `emb export` for large data. `action_log`
records every `emb act` with before/after summaries.

## 3. Spectrum: `emb spectrum`

```bash
emb spectrum --endpoint-id <dev>.<port> --channel-id <ch> --window-sec 2 --top-n 5
```

Always read `quality.warnings` before citing peaks. `JustFloat` and
`microlink_repl` are not uniformly sampled; `HIGH_JITTER` / `NON_UNIFORM_STREAM`
suppress peaks on purpose.

## 4. Export: `emb export`

```bash
emb export --table samples|events|frames --format csv|jsonl [--out FILE]
```

Streams directly from `.spt` to a file (default `.spt/exports/<table>.<format>`)
and bypasses the 64 KB SQL cap.

## 5. Logic capture & human overrides: `emb ctl`

```bash
emb ctl capture-logic --device-id <dev> [--duration-ms 900] [--spi-mode 0..3]
emb ctl import-vcd --file capture.vcd --device-id <dev>
emb ctl pause --device-id <dev> [--port-id <port>]   # yields the serial port
emb ctl resume --device-id <dev> [--port-id <port>]  # reconnects
emb ctl lock | unlock
```

`capture-logic` is read-only (no grant); `pause`/`resume` and `lock`/`unlock`
are human overrides.

## 6. Writes: `emb act` and red lines

```bash
emb act --device-id <dev> --action tx --payload "help\n" --grant-tx=<dev>
emb act --device-id <dev> --action flash --elf-path fw.elf --grant-flash=<dev>
```

- Writes require explicit session grants: `--grant-tx=<dev>` or
  `--grant-flash=<dev>`. Missing grant returns `GRANT_REQUIRED` — do not retry
  without the flag.
- Never loop or retry on `PAUSED_BY_HUMAN` or `LOCKED_BY_HUMAN`; ask the human
  to `emb ctl resume` / `emb ctl unlock`.
- `WORKSPACE_NOT_FOUND` means pass `--workspace <path>` or run `emb ctl scan`;
  never assume a previous project.
- `emb act --with-logic` captures the logic analyzer during the action.
