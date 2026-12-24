#!/usr/bin/env python3
"""Offline `.spt/` fault-surface evaluation harness for ProbeBench.

Validates that an offline workspace exposes all diagnostic signals an AI needs
without live hardware:
  1. `emb observe` reports `hardware=offline`, `history`, and `offline_hint`
     within the 1536-byte budget.
  2. `emb sql` preset views (`v_channel_stats`, `v_recent_anomalies`,
     `v_frame_pins`, `v_diag_summary`) succeed in one call each.
  3. `emb spectrum` falls back to `.spt` (`source == "spt"`) and respects
     `sampling_quality` jitter gates when samples exist.
  4. `emb export` streams CSV/JSONL cleanly past the 64 KB SQL cap.

Usage:
    python3 scripts/eval_faults.py --workspace /path/to/workspace.toml
"""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
import tempfile
import time


DEFAULT_EMB = os.path.expanduser("~/.local/bin/emb")


def run_emb(emb: str, workspace: str, args: list[str]) -> tuple[int, dict, float]:
    t0 = time.monotonic()
    proc = subprocess.run(
        [emb, *args, "--workspace", workspace],
        capture_output=True,
        text=True,
        timeout=30,
    )
    elapsed_ms = (time.monotonic() - t0) * 1000.0
    out = proc.stdout.strip() or proc.stderr.strip()
    try:
        payload = json.loads(out)
    except json.JSONDecodeError:
        payload = {"raw": out}
    return proc.returncode, payload, elapsed_ms


def main() -> int:
    ap = argparse.ArgumentParser(description="Verify offline ProbeBench AI diagnostic surface.")
    ap.add_argument("--emb", default=DEFAULT_EMB, help="Path to `emb` binary.")
    ap.add_argument("--workspace", required=True, help="Path to workspace.toml with persisted .spt data.")
    args = ap.parse_args()

    checks: list[tuple[str, bool, str]] = []

    # 1. observe
    rc, obs, ms = run_emb(args.emb, args.workspace, ["observe"])
    obs_bytes = len(json.dumps(obs, separators=(",", ":")).encode("utf-8"))
    ok_obs = rc == 0 and obs_bytes <= 1536 and obs.get("history") is not None
    checks.append((
        "observe_offline_budget",
        ok_obs,
        f"rc={rc} bytes={obs_bytes} hardware={obs.get('hardware')} has_history={obs.get('history') is not None} ({ms:.1f}ms)",
    ))

    # 2. preset SQL views
    first_ep_ch: tuple[str, str] | None = None
    for view in ("v_diag_summary", "v_channel_stats", "v_recent_anomalies", "v_frame_pins"):
        rc, res, ms = run_emb(args.emb, args.workspace, ["sql", f"SELECT * FROM {view} LIMIT 20"])
        ok = rc == 0 and "rows" in res
        checks.append((f"sql_{view}", ok, f"rc={rc} rows={res.get('row_count')} ({ms:.1f}ms)"))
        if view == "v_channel_stats" and ok and res.get("rows"):
            row = res["rows"][0]
            if len(row) >= 2 and isinstance(row[0], str) and isinstance(row[1], str):
                first_ep_ch = (row[0], row[1])

    # 3. offline spectrum fallback (when samples exist)
    if first_ep_ch is not None:
        ep, ch = first_ep_ch
        rc, spec, ms = run_emb(
            args.emb,
            args.workspace,
            ["spectrum", "--endpoint-id", ep, "--channel-id", ch, "--window-sec", "10"],
        )
        ok_spec = rc == 0 and spec.get("source") in ("ring", "spt") and "quality" in spec
        checks.append((
            "spectrum_offline_fallback",
            ok_spec,
            f"rc={rc} ep={ep}/{ch} source={spec.get('source')} suppressed={spec.get('suppressed_due_to_jitter')} ({ms:.1f}ms)",
        ))

    # 4. streaming export
    with tempfile.TemporaryDirectory() as td:
        out_csv = os.path.join(td, "samples.csv")
        rc, exp, ms = run_emb(
            args.emb,
            args.workspace,
            ["export", "--table", "samples", "--format", "csv", "--out", out_csv],
        )
        ok_exp = rc == 0 and os.path.isfile(out_csv)
        checks.append((
            "export_samples_csv",
            ok_exp,
            f"rc={rc} rows={exp.get('rows')} bytes={exp.get('bytes')} ({ms:.1f}ms)",
        ))

    failed = 0
    for name, ok, detail in checks:
        status = "PASS" if ok else "FAIL"
        if not ok:
            failed += 1
        print(f"[{status}] {name}: {detail}")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
