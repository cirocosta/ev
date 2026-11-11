"""Compare the server benchmarks of a base revision with the working tree.

Settings come from environment variables; see `make server-perf-compare`.
The result is advice: times move with machine load, counts do not.
"""

import json
import os
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

COUNTS = [
    "allocs_per_event",
    "alloc_bytes_per_event",
    "syncs_per_event",
    "read_calls_per_event",
    "write_calls_per_event",
    "switches_per_event",
]
# switches vary most between runs, so they never mark a row alone.
NOISY = "switches_per_event"
CARGO = [
    "cargo",
    "test",
    "--release",
    "-p",
    "ev-session",
    "-p",
    "ev-server",
    "--features",
    "ev-session/perf,ev-server/perf",
    "--lib",
]


def parse_bench(text):
    """Returns the EV_BENCH objects in text, ignoring other output."""
    rows = []
    for line in text.splitlines():
        if line.startswith("EV_BENCH "):
            rows.append(json.loads(line[len("EV_BENCH ") :]))
    return rows


def combine(rounds):
    """Maps (workload, case) to the least disturbed time and median counts."""
    seen = {}
    for rows in rounds:
        for row in rows:
            seen.setdefault((row["workload"], row["case"]), []).append(row)
    combined = {}
    for key, runs in seen.items():
        entry = {
            "ns": min(r["ns_median"] for r in runs),
            "ns_min": min(r["ns_min"] for r in runs),
        }
        for name in COUNTS:
            values = [r[name] for r in runs if name in r]
            if values:
                entry[name] = statistics.median(values)
        combined[key] = entry
    return combined


def count_differs(name, base, head):
    if name == "alloc_bytes_per_event":
        return abs(head - base) > 0.01 * max(abs(base), abs(head))
    return abs(head - base) > 0.05


def compare(base, head, warn=5.0, regress=10.0):
    """Returns (key, base ns, head ns, change %, flags, kind) per row.

    kind is one of slower, warn, noisy, faster, counts, only, or "" for a
    quiet row. A time flag wins over count changes as the row's kind.
    """
    out = []
    for key in sorted(base.keys() | head.keys()):
        if key not in head or key not in base:
            side = "base" if key in base else "head"
            side_row = (base if key in base else head)[key]
            ns = (side_row["ns"], None) if side == "base" else (None, side_row["ns"])
            out.append((key, *ns, None, [f"only in {side}"], "only"))
            continue
        b, h = base[key], head[key]
        change = (h["ns"] - b["ns"]) / b["ns"] * 100 if b["ns"] else 0.0
        flags, kind = [], ""
        if change > regress:
            kind = "slower"
        elif change > warn:
            kind = "warn"
        elif change < -warn:
            kind = "faster"
        # load inflates the median far more than the minimum, so a slowdown
        # counts only when the minimum rose too.
        if kind in ("slower", "warn") and b["ns_min"]:
            if (h["ns_min"] - b["ns_min"]) / b["ns_min"] * 100 <= warn:
                kind = "noisy"
        if kind:
            flags.append(kind)
        changed = []
        for name in COUNTS:
            if name in b and name in h and count_differs(name, b[name], h[name]):
                changed.append((name, f"{name} {b[name]:g} -> {h[name]:g}"))
        loud = [text for name, text in changed if name != NOISY]
        flags += loud
        if loud and not kind:
            kind = "counts"
        flags += [f"({text})" for name, text in changed if name == NOISY]
        out.append((key, b["ns"], h["ns"], change, flags, kind))
    return out


def fmt_ns(ns):
    if ns is None:
        return "-"
    for unit, scale in (("s", 1e9), ("ms", 1e6), ("us", 1e3)):
        if ns >= scale:
            return f"{ns / scale:.2f} {unit}"
    return f"{ns:.2f} ns"


def render(rows, show_all):
    shown = [r for r in rows if show_all or r[5]]
    table = [("workload", "case", "base", "head", "change", "flags")]
    for (workload, case), b, h, change, flags, _ in shown:
        pct = "" if change is None else f"{change:+.1f}%"
        table.append((workload, case, fmt_ns(b), fmt_ns(h), pct, "; ".join(flags)))
    widths = [max(len(r[i]) for r in table) for i in range(5)]
    lines = []
    for r in table if len(table) > 1 else []:
        lines.append("  ".join(c.ljust(w) for c, w in zip(r, widths)) + "  " + r[5])
    kinds = [r[5] for r in rows]
    compared = len(rows) - kinds.count("only")
    lines.append(
        f"{compared} compared, {kinds.count('slower')} slower, {kinds.count('warn')} warn, "
        f"{kinds.count('noisy')} noisy, {kinds.count('faster')} faster, {sum(1 for r in rows if any(' -> ' in f for f in r[4]))} "
        f"with count changes, {kinds.count('only')} only on one side"
    )
    return "\n".join(lines)


def run(cmd, **kwargs):
    print("+", " ".join(map(str, cmd)), file=sys.stderr, flush=True)
    return subprocess.run(cmd, **kwargs)


def git(*args, cwd=None):
    result = run(["git", *args], cwd=cwd, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        sys.exit(f"git {' '.join(args)} failed")
    return result.stdout.strip()


def prepare_base(commit, directory):
    if (directory / ".git").exists():
        git("checkout", "--detach", commit, cwd=directory)
    else:
        git("worktree", "add", "--detach", str(directory), commit)


def build(side, cwd, target):
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    cmd = [*CARGO, "--no-run", "--message-format=json"]
    result = run(cmd, cwd=cwd, env=env, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        sys.exit(f"{side} build failed")
    exes = []
    for line in result.stdout.splitlines():
        if not line.startswith("{"):
            continue
        msg = json.loads(line)
        if (
            msg.get("reason") == "compiler-artifact"
            and msg["profile"]["test"]
            and "lib" in msg["target"]["kind"]
            and msg.get("executable")
        ):
            exes.append(msg["executable"])
    if len(exes) != 2:
        sys.exit(f"{side} build gave {len(exes)} lib test binaries, want 2: {exes}")
    return exes


def wait_quiet(load, wait):
    start = time.monotonic()
    while True:
        busy = os.getloadavg()[0] >= load
        try:
            text = Path("/proc/meminfo").read_text()
        except OSError:
            text = ""
        mem = {}
        for line in text.splitlines():
            name, _, rest = line.partition(":")
            if rest.split():
                mem[name] = int(rest.split()[0])
        busy = busy or mem.get("Dirty", 0) + mem.get("Writeback", 0) >= 16 * 1024
        waited = time.monotonic() - start
        if not busy:
            break
        if waited >= wait:
            print(f"warning: host still busy after {waited:.0f}s, running anyway")
            return
        time.sleep(1)
    if waited >= 1:
        print(f"waited {waited:.0f}s for a quiet host")


def bench(side, exes, scratch, case, cpus, load, wait):
    scratch.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, EV_PERF_DIR=str(scratch))
    pin = ["taskset", "-c", cpus] if cpus and shutil.which("taskset") else []
    rows = []
    for exe in exes:
        wait_quiet(load, wait)
        cmd = [*pin, exe, "--ignored", "--nocapture", "--test-threads=1", case]
        cmd += ["--skip", "bench_server_scale"]
        result = run(
            cmd, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True
        )
        if result.returncode:
            tail = "\n".join(result.stdout.splitlines()[-20:])
            sys.exit(f"{side} bench {exe} exited {result.returncode}:\n{tail}")
        rows += parse_bench(result.stdout)
    return rows


def main():
    env = os.environ.get
    rev = env("BASE") or "main"
    rounds = int(env("ROUNDS") or 3)
    case = env("CASE") or "bench_server_"
    load, wait = float(env("LOAD") or 2.0), float(env("WAIT") or 120)
    warn, regress = float(env("WARN") or 5), float(env("REGRESS") or 10)
    target = Path(env("CARGO_TARGET_DIR") or "target").resolve() / "perf-compare"

    commit = git("rev-parse", "--verify", f"{rev}^{{commit}}")
    dirty = bool(git("status", "--porcelain"))
    print(f"base {rev} {commit[:12]}")
    print(
        f"head {git('rev-parse', 'HEAD')[:12]}{' (dirty working tree)' if dirty else ''}"
    )
    prepare_base(commit, target / "base")
    exes = {
        "base": build("base", target / "base", target / "base-target"),
        "head": build(
            "head", Path.cwd(), Path(env("CARGO_TARGET_DIR") or "target").resolve()
        ),
    }
    runs = {"base": [], "head": []}
    for n in range(rounds):
        order = ["base", "head"] if n % 2 == 0 else ["head", "base"]
        for side in order:
            print(f"round {n + 1}/{rounds}: {side}")
            runs[side].append(
                bench(
                    side,
                    exes[side],
                    target / f"scratch-{side}",
                    case,
                    env("CPUS"),
                    load,
                    wait,
                )
            )
    rows = compare(combine(runs["base"]), combine(runs["head"]), warn, regress)
    print(render(rows, bool(env("ALL"))))


if __name__ == "__main__":
    main()
