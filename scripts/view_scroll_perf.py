"""Measure CPU frame-start cadence, not physical presentation or frame throughput."""

import argparse
import itertools
import json
import math
import statistics
import subprocess
import time
from pathlib import Path

# startup timestamps are sampled separately and rounded to hundredths of a ms.
ANCHOR_TOLERANCE_MS = 1.0


def events(path: Path) -> list[dict]:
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
        result.append(event)
    return result


def frames(path: Path) -> list[dict]:
    return [e for e in events(path) if e.get("name") == "frame" and e.get("ph") == "X"]


def number(value, label: str) -> float:
    if (
        isinstance(value, bool)
        or not isinstance(value, (float, int))
        or not math.isfinite(value)
    ):
        raise ValueError(f"{label}: expected a finite number")
    return value


def clock_origin(trace: list[dict], log: Path, pid: int) -> float:
    owners = [
        e.get("tid")
        for e in trace
        if e.get("name") == "thread_name" and e.get("args", {}).get("name") == "main"
    ]
    if owners != [pid]:
        raise ValueError(f"trace PID {owners} does not match target PID {pid}")
    origins = []
    for line in log.read_text().splitlines():
        if not line.startswith("{"):
            continue
        record = json.loads(line)
        if "startup" not in record:
            continue
        matches = [
            e
            for e in trace
            if e.get("ph") == "i" and e.get("name") == record["startup"]
        ]
        if len(matches) != 1:
            raise ValueError(f"missing or ambiguous trace anchor: {record['startup']}")
        ms = number(record.get("ms"), "startup anchor ms")
        unix_ms = number(record.get("unix_ms"), "startup anchor unix_ms")
        trace_ms = number(matches[0].get("ts"), "trace anchor ts") / 1000
        if abs(trace_ms - ms) > ANCHOR_TOLERANCE_MS:
            raise ValueError(f"mismatched startup anchor: {record['startup']}")
        origins.append(unix_ms - ms)
    if not origins:
        raise ValueError("missing JSON startup log anchor")
    if max(origins) - min(origins) > ANCHOR_TOLERANCE_MS:
        raise ValueError("startup anchor clocks disagree")
    return statistics.median(origins)


def driver_interval(stdout: str, args, began_ms: float, ended_ms: float) -> dict:
    try:
        data = json.loads(stdout)
    except json.JSONDecodeError as error:
        raise ValueError("driver did not emit JSON interval metadata") from error
    if not isinstance(data, dict):
        raise TypeError("driver metadata must be an object")
    expected = {
        "pid": args.pid,
        "posted": args.count,
        "pixels": args.pixels,
        "hz": args.hz,
        "x": args.x,
        "y": args.y,
    }
    for key, value in expected.items():
        if number(data.get(key), f"driver {key}") != value:
            raise ValueError(f"driver {key} does not match the requested input")
    first = number(data.get("first_posted_unix_ms"), "driver first post")
    last = number(data.get("last_posted_unix_ms"), "driver last post")
    first_uptime = number(data.get("first_posted_uptime_s"), "driver first uptime")
    last_uptime = number(data.get("last_posted_uptime_s"), "driver last uptime")
    if not began_ms <= first <= last <= ended_ms or last_uptime < first_uptime:
        raise ValueError("driver interval is outside this invocation or reversed")
    if abs((last - first) - (last_uptime - first_uptime) * 1000) > ANCHOR_TOLERANCE_MS:
        raise ValueError("driver wall and monotonic clocks disagree")
    return data


def measurement(trace: list[dict], origin_ms: float, driver: dict) -> dict:
    start = (driver["first_posted_unix_ms"] - origin_ms) * 1000
    end = (driver["last_posted_unix_ms"] - origin_ms) * 1000
    if start < 0 or end < start:
        raise ValueError(
            "driver interval predates the trace clock origin or is reversed"
        )
    measured = []
    watermark = 0.0
    for event in trace:
        if "ts" not in event:
            continue
        ts = number(event["ts"], "trace ts")
        dur = number(
            event.get("dur") if event.get("ph") == "X" else 0, "trace duration"
        )
        if dur < 0:
            raise ValueError("negative trace duration")
        watermark = max(watermark, ts + dur)
        if (
            event.get("name") == "frame"
            and event.get("ph") == "X"
            and start <= ts
            and ts + dur <= end
        ):
            measured.append(event)
    measured.sort(key=lambda event: event["ts"])
    gaps = [(b["ts"] - a["ts"]) / 1000 for a, b in itertools.pairwise(measured)]
    durations = [event["dur"] / 1000 for event in measured]

    def p95(values: list[float]) -> float | None:
        return sorted(values)[int(len(values) * 0.95)] if values else None

    warnings = []
    if watermark < end:
        warnings.append(
            "trace has not reached the last post; buffered tail or idle activity remains unconfirmed"
        )
    if len(measured) < 2:
        warnings.append("fewer than two contained frames; no cadence estimate")
    return {
        "measurement": "CPU frame cadence",
        "input_count": driver["posted"],
        "input_hz": driver["hz"],
        "input_pixels": driver["pixels"],
        "input_interval": driver,
        "trace_origin_unix_ms": origin_ms,
        "clock_alignment_tolerance_ms": ANCHOR_TOLERANCE_MS,
        "coverage": {
            "trace_reaches_interval_end": watermark >= end,
            "trace_through_unix_ms": origin_ms + watermark / 1000,
            "leading_unobserved_ms": (measured[0]["ts"] - start) / 1000
            if measured
            else None,
            "trailing_unobserved_ms": (end - measured[-1]["ts"] - measured[-1]["dur"])
            / 1000
            if measured
            else None,
        },
        "warnings": warnings,
        "frames": len(measured),
        "gap_samples": len(gaps),
        "frame_p95_ms": p95(durations),
        "gap_p50_ms": statistics.median(gaps) if gaps else None,
        "gap_p95_ms": p95(gaps),
        "gaps_over_25ms": sum(gap > 25 for gap in gaps),
        "frames_raw": measured,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--trace", required=True, type=Path)
    parser.add_argument(
        "--log", required=True, type=Path, help="matching viewer JSON startup log"
    )
    parser.add_argument("--pid", required=True, type=int)
    parser.add_argument("--input", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--x", required=True, type=float)
    parser.add_argument("--y", required=True, type=float)
    parser.add_argument("--count", default=600, type=int)
    parser.add_argument("--pixels", default=5, type=int)
    parser.add_argument("--hz", default=120, type=float)
    args = parser.parse_args()
    origin = clock_origin(events(args.trace), args.log, args.pid)
    began_ms = time.time() * 1000
    result = subprocess.run(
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
        stdout=subprocess.PIPE,
        text=True,
    )
    driver = driver_interval(result.stdout, args, began_ms, time.time() * 1000)
    time.sleep(0.2)
    report = measurement(events(args.trace), origin, driver)
    args.output.write_text(json.dumps(report, indent=2) + "\n")
    print(
        json.dumps({key: value for key, value in report.items() if key != "frames_raw"})
    )


if __name__ == "__main__":
    main()
