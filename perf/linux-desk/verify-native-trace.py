#!/usr/bin/env python3
"""Check the two producer/consumer traces contain one complete ordered packet per serial."""
import collections
import json
import re
import sys
from pathlib import Path

STEP_NAMES = (
    "Desk frame callback",
    "Packet in queue",
    "Worker setup / hold",
    "GL commands issued",
    "GL finish API",
    "SDL swap API (not scanout)",
)

def verify(path, injected):
    data = json.loads(path.read_text())
    assert data["metadata"]["overflow_spans"] == 0, "trace truncated"
    assert "not hardware" in data["metadata"]["clock"]
    spans = [e for e in data["traceEvents"] if e["ph"] == "X"]
    by_serial = collections.defaultdict(dict)
    tracks = collections.defaultdict(list)
    counts = collections.Counter()
    prev = 0
    for e in spans:
        assert e["ts"] >= prev, "unsorted trace"
        prev = e["ts"]
        tracks[e["tid"]].append(e)
        counts[e["name"]] += 1
        if serial := e["args"]["serial"]:
            assert e["name"] not in by_serial[serial], e
            by_serial[serial]["GL finish API" if e["name"] == "GL worker fence wait" else e["name"]] = e
        assert e["dur"] >= 0
    for tid, entries in tracks.items():
        end = 0
        for e in entries:
            assert e["ts"] >= end, (tid, e, end)
            end = e["ts"] + e["dur"]
    for serial, phases in by_serial.items():
        assert tuple(sorted(phases)) == tuple(sorted(STEP_NAMES)), (serial, phases.keys())
        ui, queue, setup, issue, wait, swap = (phases[n] for n in STEP_NAMES)
        assert ui["ts"] <= queue["ts"] <= ui["ts"] + ui["dur"] + 1, serial
        assert queue["ts"] + queue["dur"] <= setup["ts"], serial
        assert setup["ts"] + setup["dur"] <= issue["ts"], serial
        assert issue["ts"] + issue["dur"] <= wait["ts"], serial
        assert wait["ts"] + wait["dur"] <= swap["ts"], serial
    assert by_serial
    assert counts["SDL input dispatch"] >= 240, counts
    hold = sorted(p["Worker setup / hold"]["dur"] for p in by_serial.values())
    overall = sorted(p["SDL swap API (not scanout)"]["ts"] + p["SDL swap API (not scanout)"]["dur"]
                     - p["Packet in queue"]["ts"] for p in by_serial.values())
    q = lambda values, p: values[(len(values) * p + 99) // 100 - 1]
    if injected:
        assert hold[0] >= 30_000, hold[:5]
    print(path.name, f"linked={len(by_serial)}, inputs={counts['SDL input dispatch']}, spans={len(spans)},",
          f"worker_setup_p50={q(hold, 50)} us, admit_to_swap_return_p95={q(overall, 95)} us")

if __name__ == "__main__":
    for value in sys.argv[1:]:
        p = Path(value)
        verify(p, p.stem == "delayed")
