#!/usr/bin/env python3
"""AI workflow end-to-end benchmark for EmbeddedBench.

Drives the real MCP stdio server (`emb mcp`) through the standard diagnostic
loop for N iterations and reports per-step latency / success:

    initialize + tools/list
    bench_observe (zero-arg)            # wide-angle snapshot
    bench_control capture_logic         # read-only live logic window (no grant)
    bench_sql action_log / protocol_frames / v_digital_aligned / sync_anchors
    bench_act tx (with session grant)   # before/after summary
    bench_observe (window_sec=5)        # post-action check
    resources/read live-context

When a daemon (`embd`) is running, `emb mcp` automatically proxies to it over
the Unix socket, so this exercises the same path an AI agent uses.

Usage:
    scripts/ai_workflow_bench.py --workspace /path/to/workspace.toml \\
        --runs 20 --duration-ms 900 --json-out /tmp/bench.json

Stdlib only. Exit code is non-zero if any iteration fails.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import select
import statistics
import subprocess
import sys
import time


DEFAULT_EMB = os.path.expanduser("~/.local/bin/emb")
OBSERVE_BUDGET_BYTES = 1536


def default_grant_device(workspace: str) -> str | None:
    """Best-effort first [[device]] id from workspace.toml (stdlib only)."""
    try:
        with open(workspace, "rb") as f:
            try:
                import tomllib  # Python >= 3.11
                doc = tomllib.load(f)
                devices = doc.get("device") or []
                if devices and isinstance(devices[0], dict):
                    return devices[0].get("id")
                return None
            except ImportError:
                pass
    except OSError:
        return None
    try:
        text = open(workspace, "r", encoding="utf-8").read()
    except OSError:
        return None
    m = re.search(r"^\s*id\s*=\s*\"([^\"]+)\"", text, re.M)
    return m.group(1) if m else None


class McpClient:
    def __init__(self, cmd: list[str], timeout: float = 60.0):
        self.proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self.timeout = timeout
        self.next_id = 0

    def _readline(self) -> str:
        assert self.proc.stdout is not None
        fd = self.proc.stdout.fileno()
        deadline = time.monotonic() + self.timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("timed out waiting for MCP response")
            r, _, _ = select.select([fd], [], [], remaining)
            if r:
                line = self.proc.stdout.readline()
                if not line:
                    err = ""
                    if self.proc.stderr is not None:
                        try:
                            err = self.proc.stderr.read()
                        except Exception:
                            pass
                    raise RuntimeError(f"MCP server closed stdout: {err.strip()}")
                return line

    def request(self, method: str, params: dict | None = None) -> dict:
        self.next_id += 1
        req_id = self.next_id
        msg = {"jsonrpc": "2.0", "id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()
        line = self._readline()
        resp = json.loads(line)
        if resp.get("id") != req_id:
            raise RuntimeError(f"unexpected MCP response id: {resp}")
        if "error" in resp and resp["error"] is not None:
            raise RuntimeError(f"MCP error for {method}: {resp['error']}")
        return resp.get("result", {})

    def notify(self, method: str, params: dict | None = None) -> None:
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def call_tool(self, name: str, arguments: dict) -> tuple[bool, dict | str, float]:
        t0 = time.perf_counter()
        res = self.request(
            "tools/call", {"name": name, "arguments": arguments}
        )
        elapsed_ms = (time.perf_counter() - t0) * 1000.0
        is_error = bool(res.get("isError"))
        content = res.get("content") or []
        text = content[0].get("text", "") if content else ""
        try:
            parsed = json.loads(text)
        except Exception:
            parsed = text
        return is_error, parsed, elapsed_ms

    def close(self) -> None:
        try:
            if self.proc.stdin:
                self.proc.stdin.close()
        except Exception:
            pass
        try:
            self.proc.wait(timeout=2)
        except Exception:
            self.proc.kill()
            try:
                self.proc.wait(timeout=2)
            except Exception:
                pass


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    s = sorted(values)
    if len(s) == 1:
        return s[0]
    k = (len(s) - 1) * (p / 100.0)
    lo = int(k)
    hi = min(lo + 1, len(s) - 1)
    frac = k - lo
    return s[lo] * (1.0 - frac) + s[hi] * frac


def run_once(
    client: McpClient,
    iteration: int,
    duration_ms: int,
    grant_device: str | None,
    sql_queries: list[str],
) -> dict:
    steps: dict[str, float] = {}
    errors: list[str] = []

    # 1. Zero-arg observe must stay under the 1.5 KB budget.
    is_err, obs, ms = client.call_tool("bench_observe", {})
    steps["observe"] = ms
    if is_err:
        errors.append(f"observe failed: {obs}")
    else:
        size = len(json.dumps(obs, separators=(",", ":"), ensure_ascii=False))
        if size > OBSERVE_BUDGET_BYTES:
            errors.append(f"observe exceeded budget: {size} > {OBSERVE_BUDGET_BYTES}")

    # 2. Read-only live logic capture (no grant).
    args: dict = {"action": "capture_logic", "params": {"duration_ms": duration_ms}}
    if grant_device:
        args["device_id"] = grant_device
    is_err, cap, ms = client.call_tool("bench_control", args)
    steps["capture_logic"] = ms
    if is_err:
        errors.append(f"capture_logic failed: {cap}")
    else:
        sync = cap.get("sync") or {}
        mode = sync.get("mode") if isinstance(sync, dict) else None
        if mode not in ("sync_hw", "ch7_hw"):
            errors.append(f"capture_logic not synchronized: {sync}")

    # 3. SQL diagnostics across the merged storage/action views.
    sql_latencies: list[float] = []
    for sql in sql_queries:
        is_err, res, ms = client.call_tool("bench_sql", {"sql": sql, "limit": 50})
        sql_latencies.append(ms)
        if is_err:
            errors.append(f"sql failed ({sql[:40]}): {res}")
    steps["sql_total"] = sum(sql_latencies)
    steps["sql_avg"] = sum(sql_latencies) / max(1, len(sql_latencies))

    # 4. Live write with explicit session grant (before/after disabled).
    if grant_device:
        is_err, act, ms = client.call_tool(
            "bench_act",
            {
                "device_id": grant_device,
                "action": "tx",
                "payload": f"bench-{iteration}\n",
            },
        )
        steps["act_tx"] = ms
        if is_err:
            errors.append(f"act tx failed: {act}")
        elif not isinstance(act, dict) or "before" not in act or "after" not in act:
            errors.append(f"act tx missing before/after: {act}")
    else:
        steps["act_tx"] = 0.0

    # 5. Post-action observe.
    is_err, obs2, ms = client.call_tool("bench_observe", {"window_sec": 5})
    steps["observe_after"] = ms
    if is_err:
        errors.append(f"observe after failed: {obs2}")
    else:
        size = len(json.dumps(obs2, separators=(",", ":"), ensure_ascii=False))
        if size > OBSERVE_BUDGET_BYTES:
            errors.append(f"observe after exceeded budget: {size} > {OBSERVE_BUDGET_BYTES}")

    # 6. live-context resource stays consistent with observe.
    t0 = time.perf_counter()
    try:
        res = client.request(
            "resources/read", {"uri": "embeddedbench://live-context"}
        )
        steps["live_context"] = (time.perf_counter() - t0) * 1000.0
        text = (res.get("contents") or [{}])[0].get("text", "")
        live = json.loads(text) if text else {}
        if "action_log" not in live:
            errors.append("live-context missing action_log")
    except Exception as exc:
        steps["live_context"] = (time.perf_counter() - t0) * 1000.0
        errors.append(f"live-context failed: {exc}")

    steps["iteration_total"] = sum(
        v for k, v in steps.items() if k != "sql_avg"
    )
    return {"iteration": iteration, "ok": not errors, "errors": errors, "ms": steps}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workspace", required=True, help="path to workspace.toml")
    parser.add_argument("--runs", type=int, default=20)
    parser.add_argument("--duration-ms", type=int, default=900)
    parser.add_argument("--emb", default=DEFAULT_EMB, help="path to emb binary")
    parser.add_argument("--socket", default=None, help="daemon Unix socket path")
    parser.add_argument(
        "--grant-device",
        default=None,
        help="device id to grant tx for; defaults to first [[device]] in workspace",
    )
    parser.add_argument(
        "--no-act",
        action="store_true",
        help="skip the bench_act tx write step (read-only benchmark)",
    )
    parser.add_argument("--json-out", default=None)
    args = parser.parse_args()

    emb = args.emb if os.path.exists(args.emb) else "emb"
    workspace = os.path.abspath(args.workspace)
    if os.path.isdir(workspace):
        workspace = os.path.join(workspace, "workspace.toml")
    if not os.path.isfile(workspace):
        print(f"workspace not found: {workspace}", file=sys.stderr)
        return 2

    grant_device = None if args.no_act else (
        args.grant_device or default_grant_device(workspace)
    )

    cmd = [emb, "mcp", "--workspace", workspace]
    if args.socket:
        cmd += ["--socket", args.socket]
    if grant_device:
        cmd += [f"--grant-tx={grant_device}"]

    sql_queries = [
        "SELECT count(*) AS n FROM action_log",
        "SELECT count(*) AS n FROM protocol_frames",
        "SELECT count(*) AS n FROM v_digital_aligned",
        "SELECT count(*) AS n FROM sync_anchors",
    ]

    client = McpClient(cmd)
    init_ms = 0.0
    try:
        t0 = time.perf_counter()
        init = client.request(
            "initialize", {"protocolVersion": "2024-11-05"}
        )
        init_ms = (time.perf_counter() - t0) * 1000.0
        client.notify("notifications/initialized")
        tools_res = client.request("tools/list", {})
        tool_names = [t.get("name") for t in tools_res.get("tools", [])]
        instructions_len = len(init.get("instructions", ""))
        if instructions_len > OBSERVE_BUDGET_BYTES:
            print(
                f"WARNING: MCP instructions {instructions_len} B > {OBSERVE_BUDGET_BYTES} B",
                file=sys.stderr,
            )

        results = []
        for i in range(1, args.runs + 1):
            r = run_once(
                client, i, args.duration_ms, grant_device, sql_queries
            )
            results.append(r)
            status = "ok" if r["ok"] else "FAIL"
            print(
                f"[{i:02d}/{args.runs}] {status} "
                f"observe={r['ms']['observe']:.0f}ms "
                f"capture={r['ms']['capture_logic']:.0f}ms "
                f"sql={r['ms']['sql_total']:.0f}ms "
                f"total={r['ms']['iteration_total']:.0f}ms"
                + (f" errors={r['errors']}" if r["errors"] else "")
            )
            sys.stdout.flush()
    finally:
        client.close()

    ok_runs = sum(1 for r in results if r["ok"])
    step_names = [
        "observe",
        "capture_logic",
        "sql_total",
        "act_tx",
        "observe_after",
        "live_context",
        "iteration_total",
    ]
    summary = {
        "workspace": workspace,
        "socket": args.socket,
        "grant_device": grant_device or None,
        "duration_ms": args.duration_ms,
        "runs": args.runs,
        "ok_runs": ok_runs,
        "failed_runs": args.runs - ok_runs,
        "instructions_bytes": instructions_len if "instructions_len" in locals() else None,
        "tools": tool_names if "tool_names" in locals() else [],
        "initialize_ms": init_ms,
        "latency_ms": {},
    }
    for name in step_names:
        vals = [r["ms"][name] for r in results]
        summary["latency_ms"][name] = {
            "p50": round(percentile(vals, 50), 2),
            "p95": round(percentile(vals, 95), 2),
            "max": round(max(vals) if vals else 0.0, 2),
            "mean": round(statistics.mean(vals) if vals else 0.0, 2),
        }
    if args.json_out:
        with open(args.json_out, "w", encoding="utf-8") as f:
            json.dump({"summary": summary, "results": results}, f, indent=2)

    print("\n=== AI workflow benchmark summary ===")
    print(
        f"runs={args.runs} ok={ok_runs} failed={args.runs - ok_runs} "
        f"tools={len(summary['tools'])} instructions={summary['instructions_bytes']}B "
        f"init={init_ms:.0f}ms"
    )
    for name in step_names:
        s = summary["latency_ms"][name]
        print(
            f"  {name:16s} p50={s['p50']:7.1f}ms p95={s['p95']:7.1f}ms "
            f"max={s['max']:7.1f}ms mean={s['mean']:7.1f}ms"
        )
    return 0 if ok_runs == args.runs else 1


if __name__ == "__main__":
    sys.exit(main())
