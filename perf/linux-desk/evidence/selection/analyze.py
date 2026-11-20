#!/usr/bin/env python3
"""Summarize the synthetic selection workload, not display timing."""
import gzip
import json
from pathlib import Path
import sys


def p95(values):
    values = sorted(values)
    return values[(len(values) * 95 + 99) // 100 - 1]


def read(path):
    src = gzip.open if path.suffix == ".gz" else open
    with src(path, "rt", encoding="utf-8") as stream:
        trace = json.load(stream)
    meta = trace["metadata"]
    assert meta["overflow_spans"] == 0
    assert meta["unadmitted_demand_inputs"] == 0
    events = trace["traceEvents"]
    inputs = [e for e in events if e["name"] == "SDL input dispatch"]
    ui = [e for e in events if e["name"] == "Desk frame callback"]
    holds = [e for e in events if e["name"] == "Worker setup / hold" and e["dur"] >= 25_000]
    overlap = sum(any(h["ts"] <= i["ts"] < h["ts"] + h["dur"] for h in holds) for i in inputs)
    assert len(inputs) >= 60 and len(ui) >= 12
    print(f"{path.name}: input={len(inputs)} held-interval inputs={overlap} "
          f"held intervals={len(holds)} UI callbacks={len(ui)} "
          f"input dispatch p95={p95(e['dur'] for e in inputs)} us "
          f"UI callback p95={p95(e['dur'] for e in ui)} us")


if __name__ == "__main__":
    for name in sys.argv[1:]:
        read(Path(name))
