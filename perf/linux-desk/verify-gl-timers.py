#!/usr/bin/env python3
"""Check GL nanosecond draw samples independently from CPU trace spans."""
import json
import sys
from pathlib import Path

for path in map(Path, sys.argv[1:]):
    trace = json.loads(path.read_text())
    spans = [s for s in trace["traceEvents"] if s["name"] == "GL commands issued"]
    values = sorted(s["args"]["gl_draw_clock_ns"] for s in spans)
    assert values and values[0] > 0
    assert len({s["args"]["serial"] for s in spans}) == len(spans)
    p = lambda pct: values[(len(values)*pct+99)//100-1] / 1_000_000
    print(f"{path.name} samples={len(values)}, draw-clock elapsed ms: p50={p(50):.3f} p95={p(95):.3f} max={p(100):.3f}")
