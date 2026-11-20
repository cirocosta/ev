#!/usr/bin/env python3
"""Compare exact Linux Desk diagnostic binaries on one X11 session.

Measures foreground, queue, driver and CPU/process memory; not physical
presentation. Save each raw trace/log alongside the report. Python 3.9+.
"""
import argparse
import hashlib
import json
import os
import re
import statistics
import subprocess
from pathlib import Path

SAMPLES = (
    ("feed", {"EV_LINUX_SDL_REPLAY_COUNT": "240", "EV_LINUX_SDL_REPLAY_US": "8333"}, "3600"),
    ("terminal-top", {}, "5400"),
)
METRICS = re.compile(
    r"^native lab (.+) us n=(\d+) p50_upper=(\d+) p95_upper=(\d+) p99_upper=(\d+) max=(\d+)$",
    re.M,
)
ALLOC = re.compile(
    r"^native lab Rust foreground allocations input=(\d+)/(\d+) B frame=(\d+)/(\d+) B",
    re.M,
)
RENDERER = re.compile(r"^X11 worker binding: egl=(true|false); renderer=(.+)$", re.M)
SWAPS = re.compile(r"^SDL live: .*?callbacks=(\d+) .*?swaps=(\d+)", re.M)
START = re.compile(r"^native lab startup witness: enabled=(true|false) duration_us=(\d+)$", re.M)
TERMINAL = re.compile(r"^native terminal: publications=(\d+) adopted_distinct=(\d+) grid=(\d+x\d+)", re.M)


def required_match(regex, text):
    result = regex.search(text)
    if result is None:
        raise ValueError(f"missing required diagnostics: {regex.pattern}")
    return result.groups()


def digest(path):
    with path.open("rb") as f:
        h = hashlib.sha256()
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
        return h.hexdigest()


def draw_clock_coverage(events):
    """Never compute tail values from silently censored GPU samples."""
    eligible = {}
    for span in events:
        if span["name"] != "GL commands issued":
            continue
        serial = span["args"]["serial"]
        if not serial or serial in eligible:
            raise ValueError("GL spans lack distinct admitted frame serials")
        eligible[serial] = span["args"].get("gl_draw_clock_ns")
    valid = sorted(ns for ns in eligible.values() if isinstance(ns, int) and ns > 0)
    # At least 100 independent submitted frames are needed for a useful
    # nearest-rank p99. Keep CPU results even if GL timing is incomplete.
    complete = len(valid) == len(eligible) and len(valid) >= 100
    report = {
        "eligible": len(eligible),
        "samples": len(valid),
        "missing_or_zero": len(eligible) - len(valid),
        "percentiles_reported": complete,
    }
    if complete:
        report.update({str(p): valid[(len(valid) * p + 99) // 100 - 1]
                       for p in (50, 95, 99, 100)})
    return report


def summarize(log, trace, fixture):
    egl, renderer = required_match(RENDERER, log)
    callbacks, swaps = map(int, required_match(SWAPS, log))
    if not callbacks or not swaps:
        raise ValueError("expected a live native X11 worker run")
    if "separate graphics worker: native SDL/X11; diagnostic delay=0 us" not in log:
        raise ValueError("expected the unpaused X11 worker")
    if trace["metadata"]["overflow_spans"] != 0:
        raise ValueError("trace buffer overflow; no valid comparison")
    gpu = draw_clock_coverage(trace["traceEvents"])
    if fixture == "feed":
        if "SDL replay synthetic: requested=240 enqueued=240 received=240" not in log:
            raise ValueError("feed input was dropped; inspect raw logs before comparing timing")
        behavior = {"delivered_events": 240}
    else:
        published, adopted, grid = required_match(TERMINAL, log)
        # The first callback may adopt the snapshot already current at entry.
        if not 0 < int(adopted) <= int(published) + 1:
            raise ValueError("missing valid terminal adoption")
        behavior = {"published": int(published), "adopted": int(adopted), "grid": grid}
    metrics = {
        name: dict(zip(("n", "p50_upper", "p95_upper", "p99_upper", "max"), map(int, values)))
        for name, *values in METRICS.findall(log)
    }
    for name in ("foreground frame callback", "graphics admission to observed GL completion"):
        if metrics.get(name, {}).get("n", 0) < 1:
            raise ValueError(f"no samples for {name}")
    counts = map(int, required_match(ALLOC, log))
    return {
        "renderer": renderer,
        "egl_binding": egl == "true",
        "software_renderer_name": any(
            s in renderer.lower() for s in ("llvmpipe", "softpipe", "swrast", "software", "swiftshader")
        ),
        "callbacks": callbacks,
        "swap_api_returns": swaps,
        "behavior": behavior,
        "host_wall_clock_us": metrics,
        "foreground_rust_allocations": dict(zip(("input", "input_bytes", "frame", "frame_bytes"), counts)),
        "gl_draw_query_ns": gpu,
    }


def run(binary, slot, fixture, flags, duration, binding, no_start_capture):
    slot.mkdir()
    trace_path = slot / "trace.json"
    # Keep the user's desktop/loader configuration, not lab flags from
    # a previous experiment. Recording builds paths outside the benchmark.
    env = {key: value for key, value in os.environ.items() if not key.startswith("EV_LINUX_")}
    if binding == "egl":
        env["SDL_VIDEO_X11_FORCE_EGL"] = "1"
    else:
        env.pop("SDL_VIDEO_X11_FORCE_EGL", None)
    env.update(flags, SDL_VIDEODRIVER="x11", EV_LINUX_DIRECT_EGL="1", EV_LINUX_SDL="1",
               EV_LINUX_GRAPHICS_WORKER="1", EV_LINUX_X11_FD_WAKE="1", EV_LINUX_X11_REPORT_BINDING="1",
               EV_LINUX_SDL_TRACE=str(trace_path), EV_LINUX_SDL_TRACE_GPU="1",
               EV_LINUX_CAPTURE_HEIGHT="800", EV_LINUX_SDL_LIVE_MS=duration,
               EV_LINUX_PREPARE_WORKERS="2", EV_LINUX_ATLAS_PAGE="512")
    if no_start_capture:
        env["EV_LINUX_SDL_NO_START_CAPTURE"] = "1"
    # No shell, one timed child per process. wait4's RSS is that child's
    # high-water mark; getrusage(RUSAGE_CHILDREN) would leak previous peaks.
    with (slot / "app.log").open("wb") as output:
        child = subprocess.Popen([str(binary), str(slot / "initial.png"), fixture, "dark", "1200"],
                                 env=env, stdin=subprocess.DEVNULL, stdout=output,
                                 stderr=subprocess.STDOUT)
        try:
            _, status, usage = os.wait4(child.pid, 0)
            child.returncode = os.waitstatus_to_exitcode(status)
        finally:
            if child.returncode is None:
                child.kill()
                child.wait()
    if child.returncode != 0:
        raise ValueError(f"renderer exited {child.returncode}")
    text = (slot / "app.log").read_text(encoding="utf-8")
    metrics = summarize(text,
                        json.loads(trace_path.read_text(encoding="utf-8")), fixture)
    if capture := START.search(text):
        metrics["startup_witness_us"] = int(capture[2])
    initial = slot / "initial.png"
    if no_start_capture:
        if capture is None or capture[1] != "false" or initial.exists():
            raise ValueError("binary did not honor --no-start-capture")
    elif not initial.is_file():
        raise ValueError("initial proof capture is missing")
    if binding == "egl" and not metrics["egl_binding"]:
        raise ValueError("forced EGL did not bind")
    metrics["process_peak_rss_kib"] = usage.ru_maxrss
    metrics["process_cpu_seconds"] = round(usage.ru_utime + usage.ru_stime, 6)
    (slot / "metrics.json").write_text(json.dumps(metrics, indent=2) + "\n", encoding="utf-8")
    return metrics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("out", type=Path, help="new output directory")
    parser.add_argument("--baseline", type=Path, help="a second binary using this same diagnostic schema")
    parser.add_argument("--no-start-capture", action="store_true",
                        help="omit startup PNG/readback; older binaries must be rebuilt")
    parser.add_argument("--binding", choices=("sdl-default", "egl"), default="sdl-default")
    parser.add_argument("--pairs", type=int, default=5)
    parser.add_argument("--require-nonsoftware", action="store_true",
                        help="reject recognizable software adapter names; independently verify GPU/scanout")
    args = parser.parse_args()
    if not 1 <= args.pairs <= 20 or not os.environ.get("DISPLAY"):
        parser.error("requires an X11 DISPLAY and 1..20 repetitions")
    binaries = {"candidate": args.candidate.resolve()}
    if args.baseline is not None:
        binaries = {"baseline": args.baseline.resolve(), **binaries}
    args.out = args.out.resolve()
    args.out.mkdir(parents=True)
    report = {"binary_sha256": {label: digest(binary) for label, binary in binaries.items()},
              "clock_scope": "host and GL draw query only; swap return is not presentation",
              "requested_binding": args.binding, "initial_capture": not args.no_start_capture,
              "backends": {}, "runs": []}
    for fixture, flags, duration in SAMPLES:
        for repeat in range(1, args.pairs + 1):
            labels = list(binaries)
            if repeat % 2 == 0:
                labels.reverse()
            for label in labels:
                slot = args.out / f"{fixture}-{label}-{repeat:02}"
                try:
                    data = run(binaries[label], slot, fixture, flags, duration, args.binding, args.no_start_capture)
                except (ValueError, OSError, KeyError) as exc:
                    raise SystemExit(f"{slot}: {exc}") from exc
                report["runs"].append(dict(data, fixture=fixture, label=label, repeat=repeat, raw=slot.name))
                renderer = report["backends"].setdefault("renderer", data["renderer"])
                binding = report["backends"].setdefault("egl_binding", data["egl_binding"])
                if binding != data["egl_binding"]:
                    raise SystemExit(f"{slot}: actual graphics binding changed")
                if renderer != data["renderer"]:
                    raise SystemExit(f"{slot}: renderer changed: {renderer} vs {data['renderer']}")
                if args.require_nonsoftware and data["software_renderer_name"]:
                    raise SystemExit(f"{slot}: software renderer {renderer}; does not qualify")
                gpu = data["gl_draw_query_ns"]
                print(f"{slot.name}: {renderer}; {data['swap_api_returns']} swap API returns; "
                      f"{data['process_peak_rss_kib']} KiB peak RSS; "
                      f"GL draw queries {gpu['samples']}/{gpu['eligible']} "
                      f"(percentiles={'reported' if gpu['percentiles_reported'] else 'withheld'})", flush=True)
    for fixture, _, _ in SAMPLES:
        for label in binaries:
            matching = [r for r in report["runs"] if r["fixture"] == fixture and r["label"] == label]
            p95 = [r["host_wall_clock_us"]["foreground frame callback"]["p95_upper"] for r in matching]
            print(f"{fixture} {label}: foreground callback p95 across runs {p95} us "
                  f"(median={statistics.median(p95):g} us)")
    (args.out / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
