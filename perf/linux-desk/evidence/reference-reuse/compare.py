#!/usr/bin/env python3
"""Compare native, unheld feed replays using process timestamps, not FPS."""
import gzip
import json
from pathlib import Path
import sys


def nd(rows, p):
    selected = sorted(rows)
    return selected[(len(selected) * p + 99) // 100 - 1]


def read(path):
    path = Path(path)
    read_text = gzip.open if path.suffix == ".gz" else open
    with read_text(path, "rt", encoding="utf-8") as f:
        d = json.load(f)
    events = d["traceEvents"]
    assert d["metadata"]["overflow_spans"] == 0
    assert d["metadata"]["unadmitted_demand_inputs"] == 0
    assert sum(e["name"] == "SDL input dispatch" for e in events) == 241
    callbacks = {
        e["args"]["serial"]: e["args"]["demand_last_input"]
        for e in events if e["name"] == "Desk frame callback"
        and "demand_last_input" in e["args"]
    }
    rows = [
        e["args"] for e in events if e["name"] == "GL commands issued"
        and 16 <= callbacks.get(e["args"]["serial"], 0) <= 225
    ]
    assert len(rows) >= 100, "insufficient comparable frames"
    assert all(0 < r["calling_thread_cpu_ns"] <= r["calling_thread_cpu_wall_ns"] for r in rows)
    ns = [[r[key] for r in rows] for key in (
        "calling_thread_cpu_ns", "calling_thread_cpu_wall_ns", "worker_packet_cpu_ns"
    )]
    ref = [r["upload_bytes"]["retained_index"] for r in rows]
    assert all(type(x) is int and x >= 0 for x in ref)
    uploads = [r["upload_bytes"]["retained_instance"] for r in rows]
    print(f"{path.name.removesuffix('.gz').removesuffix('.json'):>3} {len(rows):>3} "
          f"{ref.count(0):>3} {sum(ref):>10} {nd(ref,95):>6} {sum(uploads):>11} "
          + " ".join("/".join(f"{nd(seq,p)/1_000_000:5.3f}" for p in (50,95,99)) for seq in ns))


if __name__ == "__main__":
    print("run   n   0    index B  ixp95  instance B GL CPU (ms)      GL elapsed (ms)  packet CPU (ms)")
    print("                                                     p50/p95/p99      p50/p95/p99      p50/p95/p99")
    for path in sys.argv[1:]:
        read(path)
