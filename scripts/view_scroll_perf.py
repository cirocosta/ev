"""Measure CPU frame-start cadence, not physical presentation or frame throughput."""

import argparse
import itertools
import json
import statistics
import subprocess
import time
from pathlib import Path


def frames(path: Path) -> list[dict]:
    lines = path.read_text().splitlines()
    result = []
    for index, line in enumerate(lines):
        value = line.lstrip("[").rstrip().rstrip(",")
        if not value or value == "]":
            continue
        try:
            event = json.loads(value)
        except json.JSONDecodeError:
            # the writer may still be appending its last event.
            if index == len(lines) - 1:
                break
            raise
        if event.get("name") == "frame" and event.get("ph") == "X":
            result.append(event)
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trace", required=True, type=Path)
    parser.add_argument("--pid", required=True, type=int)
    parser.add_argument("--input", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--x", required=True, type=float)
    parser.add_argument("--y", required=True, type=float)
    parser.add_argument("--count", default=600, type=int)
    parser.add_argument("--pixels", default=5, type=int)
    parser.add_argument("--hz", default=120, type=float)
    args = parser.parse_args()
    before = len(frames(args.trace))
    subprocess.run(
        [
            str(args.input.resolve()),
            str(args.pid),
            str(args.count),
            str(args.pixels),
            str(args.x),
            str(args.y),
            str(args.hz),
        ],
        check=True,
    )
    time.sleep(0.2)
    measured = frames(args.trace)[before:]
    if len(measured) < 100:
        raise RuntimeError(
            f"only {len(measured)} frames; verify input, viewport movement and trace"
        )
    gaps = [(b["ts"] - a["ts"]) / 1000 for a, b in itertools.pairwise(measured)]
    durations = [event["dur"] / 1000 for event in measured]

    def p95(values: list[float]) -> float:
        return sorted(values)[int(len(values) * 0.95)]

    summary = {
        "input_count": args.count,
        "input_hz": args.hz,
        "input_pixels": args.pixels,
        "frames": len(measured),
        "frame_p95_ms": p95(durations),
        "gap_p50_ms": statistics.median(gaps),
        "gap_p95_ms": p95(gaps),
        "gaps_over_25ms": sum(gap > 25 for gap in gaps),
    }
    args.output.write_text(
        json.dumps({**summary, "frames_raw": measured}, indent=2) + "\n"
    )
    print(json.dumps(summary))


if __name__ == "__main__":
    main()
