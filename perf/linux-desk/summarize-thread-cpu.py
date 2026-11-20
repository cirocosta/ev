#!/usr/bin/env python3
"""Summarize optional calling-thread CPU samples and GL upload traffic."""
import gzip
import json
from pathlib import Path
import sys

UPLOADS = ("retained_instance", "retained_index", "transform", "transient", "glyph", "image")


def p95(values):
    values = sorted(values)
    return values[(len(values) * 95 + 99) // 100 - 1]


def verify(path):
    read = gzip.open if path.suffix == ".gz" else open
    with read(path, "rt", encoding="utf-8") as stream:
        doc = json.load(stream)
    assert doc["metadata"]["overflow_spans"] == 0, "sample trace overflow"
    events = doc["traceEvents"]
    foreground = [e for e in events if e["name"] == "Desk frame callback"]
    gl = [e for e in events if e["name"] == "GL commands issued"]
    print(f"{path.name}: {len(foreground)} UI callbacks, {len(gl)} GL issues")
    for label, rows in [("UI", foreground), ("GL issue", gl)]:
        samples = []
        invalid = []
        for e in rows:
            args = e["args"]
            cpu = args.get("calling_thread_cpu_ns")
            wall = args.get("calling_thread_cpu_wall_ns")
            if cpu is None or wall is None or cpu > wall + 100_000:
                invalid.append((args["serial"], cpu, wall))
            else:
                samples.append((wall, cpu, args["serial"]))
        print(f"  {label} matched CPU windows: valid {len(samples)}/{len(rows)}; "
              f"inconsistent/missing {len(invalid)}")
        for serial, cpu, wall in invalid[:5]:
            print(f"  excluded serial={serial}: CPU_ns={cpu}, wall_ns={wall}")
        if samples:
            print(f"  {label}: elapsed p95 {p95(wall for wall, _, _ in samples)/1e6:.3f} ms; "
                  f"calling-thread CPU p95 {p95(cpu for _, cpu, _ in samples)/1e6:.3f} ms")
        for wall, cpu, serial in sorted(samples, reverse=True)[:3]:
            print(f"  {label} wall tail serial={serial}: {wall/1e6:.3f} ms "
                  f"elapsed, {cpu/1e6:.3f} ms calling-thread CPU")
    worker_cpu = [e["args"]["worker_packet_cpu_ns"] for e in gl]
    assert all(ns >= e["args"]["calling_thread_cpu_ns"] for ns, e in zip(worker_cpu, gl))
    print(f"  worker total CPU p95 per packet {p95(worker_cpu)/1e6:.3f} ms")
    for key in UPLOADS:
        values = [e["args"]["upload_bytes"][key] for e in gl]
        assert all(type(x) is int and x >= 0 for x in values)
        print(f"  {key} upload B: total={sum(values)} p95={p95(values)}")


if __name__ == "__main__":
    for name in sys.argv[1:]:
        verify(Path(name))
