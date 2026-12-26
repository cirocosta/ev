"""Compare the server benchmarks of a base revision with the working tree.

Settings come from environment variables; see `make server-perf-compare`.
The result is advice: times move with machine load, counts do not.
"""

import json
import os
import shlex
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

# always printed, so the timing rounds supply them.
ALLOCS = ["allocs_per_event", "alloc_bytes_per_event"]
# printed only under EV_PERF_COUNTS=1, because measuring them costs two system
# calls beside every timed sample; one extra run per side supplies them.
SYSTEM = [
    "syncs_per_event",
    "read_calls_per_event",
    "write_calls_per_event",
    "switches_per_event",
]
COUNTS = ALLOCS + SYSTEM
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
    prefix = "EV_BENCH "
    rows = []
    # splitlines would also split Unicode separators inside JSON strings.
    for line in text.split("\n"):
        if line.startswith(prefix):
            rows.append(json.loads(line[len(prefix) :]))
    return rows


def combine(rounds, counted=()):
    """Maps (workload, case) to the least disturbed time and median counts.

    Times and allocation counts come from the timing rounds. System counts
    come from the rows of the counts run alone, whose times are ignored.
    """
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
        for name in ALLOCS:
            values = [r[name] for r in runs if name in r]
            if values:
                entry[name] = statistics.median(values)
        combined[key] = entry
    for row in counted:
        entry = combined.get((row["workload"], row["case"]))
        if entry is None:
            continue
        for name in SYSTEM:
            if name in row:
                entry[name] = row[name]
    return combined


def unreported(combined):
    """Returns the system count keys that no row reports."""
    return [n for n in SYSTEM if not any(n in e for e in combined.values())]


def count_differs(name, base, head):
    if name == "alloc_bytes_per_event":
        return abs(head - base) > 0.01 * max(abs(base), abs(head))
    return abs(head - base) > 0.05


def compare(base, head, warn=5.0, regress=10.0):
    """Returns (key, base ns, head ns, change %, flags, kind, marked) per row.

    kind is one of slower, warn, noisy, faster, counts, only, or "" for a
    quiet row. A time flag wins over count changes as the row's kind. marked
    is true when a count other than switches changed.
    """
    out = []
    for key in sorted(base.keys() | head.keys()):
        base_only = key not in head
        if base_only or key not in base:
            side = "base" if base_only else "head"
            side_row = (base if base_only else head)[key]
            ns = (side_row["ns"], None) if base_only else (None, side_row["ns"])
            # a new case has nothing to compare against; its counts are its budget.
            counts = [f"{n} {side_row[n]:g}" for n in COUNTS if n in side_row]
            out.append((key, *ns, None, [f"only in {side}", *counts], "only", False))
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
        # counts only when the minimum rose too. The limit: a slowdown that
        # touches only slow samples (a tail) leaves the minimum alone and
        # reads as noisy, so a noisy row needs a rerun before either reading.
        if kind in ("slower", "warn"):
            min_change = (
                (h["ns_min"] - b["ns_min"]) / b["ns_min"] * 100 if b["ns_min"] else 100
            )
            if min_change <= warn:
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
        out.append((key, b["ns"], h["ns"], change, flags, kind, bool(loud)))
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
    lines = []
    if shown:
        table = [("workload", "case", "base", "head", "change", "flags")]
        for (workload, case), b, h, change, flags, _, _ in shown:
            pct = "" if change is None else f"{change:+.1f}%"
            table.append((workload, case, fmt_ns(b), fmt_ns(h), pct, "; ".join(flags)))
        widths = [max(len(r[i]) for r in table) for i in range(5)]
        for r in table:
            lines.append("  ".join(c.ljust(w) for c, w in zip(r, widths)) + "  " + r[5])
    kinds = [r[5] for r in rows]
    compared = len(rows) - kinds.count("only")
    lines.append(
        f"{compared} compared, {kinds.count('slower')} slower, {kinds.count('warn')} warn, "
        f"{kinds.count('noisy')} noisy, {kinds.count('faster')} faster, {sum(r[6] for r in rows)} "
        f"with count changes, {kinds.count('only')} only on one side"
    )
    return "\n".join(lines)


def run(cmd, **kwargs):
    print("+", shlex.join(map(str, cmd)), file=sys.stderr, flush=True)
    return subprocess.run(cmd, check=False, **kwargs)


def git(*args, cwd=None):
    result = run(["git", *args], cwd=cwd, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        sys.exit(f"git {' '.join(args)} failed")
    return result.stdout.strip()


def prepare_base(commit, directory):
    # a deleted target/ leaves a stale registration that fails `worktree add`.
    git("worktree", "prune")
    if (directory / ".git").exists():
        # the worktree belongs to this tool: --force drops local changes, such
        # as a rewritten lock file, so they neither leak into the base nor
        # fail the checkout.
        git("checkout", "--detach", "--force", commit, cwd=directory)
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
        if not busy:
            try:
                text = Path("/proc/meminfo").read_text()
            except OSError:
                text = ""
            mem = {}
            for line in text.splitlines():
                name, _, rest = line.partition(":")
                if name not in ("Dirty", "Writeback"):
                    continue
                fields = rest.split(maxsplit=1)
                if fields:
                    mem[name] = int(fields[0])
            busy = mem.get("Dirty", 0) + mem.get("Writeback", 0) >= 16 * 1024
        waited = time.monotonic() - start
        if not busy:
            break
        if waited >= wait:
            print(f"warning: host still busy after {waited:.0f}s, running anyway")
            return
        time.sleep(min(1, wait - waited))
    if waited >= 1:
        print(f"waited {waited:.0f}s for a quiet host")


def bench(side, exes, scratch, case, cpus, load, wait, counts=False):
    """Runs each binary once and returns its EV_BENCH rows.

    counts asks for system counts and skips the quiet-host wait: counts do
    not move with load.
    """
    scratch.mkdir(parents=True, exist_ok=True)
    env = dict(os.environ, EV_PERF_DIR=str(scratch))
    if counts:
        env["EV_PERF_COUNTS"] = "1"
    else:
        env.pop("EV_PERF_COUNTS", None)
    pin = ["taskset", "-c", cpus] if cpus and shutil.which("taskset") else []
    rows = []
    for exe in exes:
        if not counts:
            wait_quiet(load, wait)
        cmd = [*pin, exe, "--ignored", "--nocapture", "--test-threads=1", case]
        cmd += ["--skip", "bench_server_scale"]
        # stderr stays apart so a diagnostic cannot corrupt an EV_BENCH line.
        result = run(
            cmd,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        if result.returncode:
            out = "\n".join(result.stdout.splitlines()[-20:])
            err = "\n".join(result.stderr.splitlines()[-20:])
            sys.exit(
                f"{side} bench {exe} exited {result.returncode}:\n"
                f"stdout:\n{out}\nstderr:\n{err}"
            )
        rows += parse_bench(result.stdout)
    return rows


def main():
    env = os.environ.get
    rev = env("BASE") or "main"
    rounds = int(env("ROUNDS") or 3)
    case = env("CASE") or "bench_server_"
    load, wait = float(env("LOAD") or 2.0), float(env("WAIT") or 120)
    warn, regress = float(env("WARN") or 5), float(env("REGRESS") or 10)
    cargo_target = Path(env("CARGO_TARGET_DIR") or "target").resolve()
    target = cargo_target / "perf-compare"

    commit = git("rev-parse", "--verify", f"{rev}^{{commit}}")
    dirty = bool(git("status", "--porcelain"))
    print(f"base {rev} {commit[:12]}")
    print(
        f"head {git('rev-parse', 'HEAD')[:12]}{' (dirty working tree)' if dirty else ''}"
    )
    prepare_base(commit, target / "base")
    exes = {
        "base": build("base", target / "base", target / "base-target"),
        "head": build("head", Path.cwd(), cargo_target),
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
    combined = {"base": {}, "head": {}}
    for side in ("base", "head"):
        if not any(runs[side]):
            # a case new on one side lists its rows as only on that side.
            print(f"{side} printed no EV_BENCH rows for CASE={case}")
            continue
        print(f"counts round: {side}")
        counted = bench(
            side,
            exes[side],
            target / f"scratch-{side}",
            case,
            env("CPUS"),
            load,
            wait,
            counts=True,
        )
        combined[side] = combine(runs[side], counted)
    if not combined["base"] and not combined["head"]:
        sys.exit(f"neither side printed EV_BENCH rows for CASE={case}")
    for side in ("base", "head"):
        missing = unreported(combined[side])
        if combined[side] and missing:
            print(f"{side} does not report {', '.join(missing)}: not compared")
    rows = compare(combined["base"], combined["head"], warn, regress)
    print(render(rows, bool(env("ALL"))))


if __name__ == "__main__":
    main()
