"""Opt-in live codemode eval. Uses only the Python standard library."""

import argparse
import collections
import hashlib
import json
import os
import random
import re
import signal
import subprocess
import tempfile
import time
from pathlib import Path

MODEL = "deepseek/deepseek-v4.1-flash-1017"
TASKS = ("ledger", "regions", "logs", "small")
FORMAT = "\nUse no subagents. Do not modify files. Finish with ANSWER: <compact JSON>."


def fixture(root, task, seed):
    """Return the fixed prompt/oracle; a null root skips writing input files."""
    rng = random.Random(seed)
    if task in ("ledger", "regions"):
        rows = [
            {
                "region": rng.choice(["east", "west", "north"]),
                "paid": rng.choice([True, False]),
                "cents": rng.randrange(10000),
            }
            for _ in range(600)
        ]
        totals = collections.Counter()
        for row in rows:
            if row["paid"]:
                totals[row["region"]] += row["cents"]
        expected = {"regions": sorted(totals.items(), key=lambda x: (-x[1], x[0]))}
        # JSON arrays, not Python tuples, are the oracle.
        expected = json.loads(json.dumps(expected))
        if task == "ledger":
            if root is not None:
                (root / "ledger.json").write_text(json.dumps(rows))
            source = "ledger.json"
        else:
            if root is not None:
                (root / "orders").mkdir()
                for part in range(6):
                    (root / "orders" / f"{part}.json").write_text(
                        json.dumps(rows[part::6])
                    )
            source = "all six JSON files in orders/"
        prompt = (
            f"Across {source}, sum cents per region only for rows with paid=true. "
            'Return {"regions":[[region,total],...]} in descending total order, '
            "breaking ties by region ascending. Keep amounts as integer cents."
        )
    elif task == "logs":
        lines = [
            f"{rng.choice(['INFO', 'ERROR'])} service={rng.choice(['api', 'web', 'db'])}"
            for _ in range(1500)
        ]
        if root is not None:
            (root / "service.log").write_text("\n".join(lines) + "\n")
        counts = collections.Counter(
            s.split("=")[1] for s in lines if s.startswith("ERROR ")
        )
        expected = {"errors": dict(counts)}
        prompt = (
            "Count ERROR lines by service in service.log. Return "
            '{"errors":{"api":N,"web":N,"db":N}}.'
        )
    else:
        if root is not None:
            (root / "small.json").write_text(
                '[{"id":"a","score":2},{"id":"b","score":9}]'
            )
        expected = {"ids": ["b"]}
        prompt = 'Read small.json; return ids with score above 5 as {"ids":[...]}.'
    return prompt + FORMAT, expected


def same(actual, expected):
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(
            same(actual[k], v) for k, v in expected.items()
        )
    if isinstance(expected, list):
        return len(actual) == len(expected) and all(
            same(a, b) for a, b in zip(actual, expected)
        )
    return actual == expected


def passed(row, actual, expected):
    return (
        row.get("journal_status") == "complete"
        and row.get("turn_status") == "done"
        and row.get("exit") == 0
        and not row.get("timed_out")
        and not row.get("cleanup_errors")
        and not row.get("missing_program_results")
        and not row.get("missing_tool_results")
        and not row.get("missing_nested_results")
        and not row.get("tool_evidence_errors")
        and same(actual, expected)
    )


def tool_evidence(events):
    """Account for issued/result identities without replaying session authority."""
    issued = {}
    pending = {}
    errors = 0
    missing_tools = missing_nested = 0

    def identity(value):
        return isinstance(value, str) and bool(value)

    def admit(call, parent):
        nonlocal errors
        if (
            not isinstance(call, dict)
            or not identity(call.get("id"))
            or not identity(call.get("name"))
            or call["id"] in issued
        ):
            errors += 1
            return
        if parent is not None and (
            not identity(parent) or issued.get(parent) != ("codemode", None)
        ):
            errors += 1
        issued[call["id"]] = (call["name"], parent)
        pending[call["id"]] = parent

    def finish(call, parent):
        nonlocal errors
        if not identity(call) or call not in pending or pending[call] != parent:
            errors += 1
            return
        del pending[call]

    for event in events:
        if event.get("type") in ("turn.start", "turn.end"):
            missing_tools += sum(parent is None for parent in pending.values())
            missing_nested += sum(parent is not None for parent in pending.values())
            pending.clear()
            if event["type"] == "turn.start":
                issued.clear()
        message = event.get("message", {})
        for call in message.get("tool_calls", []):
            admit(call, None)
        if message.get("role") == "tool":
            finish(message.get("tool_call_id"), None)
        if event.get("type") == "codemode.call":
            payload = event.get("codemode_call")
            if not isinstance(payload, dict) or not identity(payload.get("parent")):
                errors += 1
            else:
                admit(payload.get("call"), payload["parent"])
        if event.get("type") == "codemode.result":
            payload = event.get("codemode_result")
            if not isinstance(payload, dict) or not identity(payload.get("parent")):
                errors += 1
            else:
                finish(payload.get("call"), payload["parent"])
                if payload.get("interrupted"):
                    errors += 1
    return {
        "missing_tool_results": missing_tools
        + sum(parent is None for parent in pending.values()),
        "missing_nested_results": missing_nested
        + sum(parent is not None for parent in pending.values()),
        "tool_evidence_errors": errors,
    }


def turn_events(events):
    """Keep implicit fixtures in turn zero and each explicit turn distinct."""
    turn = 0
    for index, event in enumerate(events):
        if event.get("type") == "turn.start":
            turn += 1
        yield turn, index, event


def measure(events):
    scoped = list(turn_events(events))
    scoped_calls = [
        ((turn, call["id"]), call, index)
        for turn, index, event in scoped
        for call in event.get("message", {}).get("tool_calls", [])
    ]
    calls = [call for _, call, _ in scoped_calls]
    results = {
        (turn, event["message"]["tool_call_id"]): event["message"]
        for turn, _, event in scoped
        if event.get("message", {}).get("role") == "tool"
    }
    program_ids = [key for key, call, _ in scoped_calls if call["name"] == "codemode"]
    program_keys = set(program_ids)
    programs = [results.get(key) for key in program_ids]
    errors = [result["text"] for result in programs if result and result.get("failed")]
    issued = {key: index for key, _, index in scoped_calls}
    first_failure = next(
        (
            index
            for turn, index, event in scoped
            if (turn, event.get("message", {}).get("tool_call_id")) in program_keys
            and event["message"].get("failed")
        ),
        len(events),
    )
    recovered = any(
        issued[key] > first_failure
        and results.get(key) is not None
        and not results[key].get("failed")
        for key in program_ids
    )
    usage = [e.get("message", {}).get("call", {}).get("usage", {}) for e in events]
    shell = [c for c in calls if c["name"] == "shell"]
    nested = [
        e["codemode_call"]["call"] for e in events if e.get("type") == "codemode.call"
    ]
    nested_shell = [c for c in nested if c["name"] == "shell"]
    return {
        **tool_evidence(events),
        "read_fanout_widths": [
            sum(
                c["name"] in ("read_file", "glob_files", "grep_files")
                for c in e.get("message", {}).get("tool_calls", [])
            )
            for e in events
            if sum(
                c["name"] in ("read_file", "glob_files", "grep_files")
                for c in e.get("message", {}).get("tool_calls", [])
            )
            > 1
        ],
        "tools": dict(collections.Counter(c["name"] for c in calls)),
        "nested": dict(collections.Counter(c["name"] for c in nested)),
        "program_calls": len(programs),
        "first_program_ok": None
        if not programs or programs[0] is None
        else not programs[0].get("failed", False),
        "recovered": recovered,
        "program_errors": errors,
        "missing_program_results": sum(r is None for r in programs),
        "direct_shell": len(shell),
        "nested_shell": len(nested_shell),
        "script_attempts": sum(
            bool(
                re.search(
                    r"\b(python[\d.]*|node|ruby|perl)\b", str(c.get("arguments", {}))
                )
            )
            for c in shell + nested_shell
        ),
        "input_tokens": sum(u.get("input_tokens", 0) for u in usage),
        "output_tokens": sum(u.get("output_tokens", 0) for u in usage),
        "requests": sum(bool(e.get("message", {}).get("call")) for e in events),
    }


def stop(process, graceful=False, deadline=None):
    if process is None:
        return
    deadline = time.monotonic() + 10 if deadline is None else deadline
    try:
        os.killpg(process.pid, signal.SIGINT if graceful else signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        process.wait(timeout=max(0.01, min(5, deadline - time.monotonic() - 1)))
    except subprocess.TimeoutExpired:
        pass
    # the leader can exit while a same-group child ignores the first signal.
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait(timeout=max(0.01, deadline - time.monotonic()))


def redact(text, key):
    return text.replace(key, "[REDACTED]")


def run(binary, task, seed, out, timeout, key, instructions=""):
    out.mkdir()
    root = Path(
        tempfile.mkdtemp(
            prefix="evce-",
            dir="/private/tmp" if Path("/private/tmp").exists() else None,
        )
    )
    os.chmod(root, 0o700)
    for name in ("home", "state", "codex", "work"):
        (root / name).mkdir(mode=0o700)
    (root / "home" / "AGENTS.md").write_text(instructions)
    prompt, expected = fixture(root / "work", task, seed)
    (out / "prompt.txt").write_text(prompt)
    env = {k: v for k, v in os.environ.items() if not k.startswith("EV_")}
    env.update(
        EV_HOME=str(root / "home"),
        EV_STATE=str(root / "state"),
        CODEX_HOME=str(root / "codex"),
        EV_ROUTINES="off",
        OPENROUTER_API_KEY=key,
    )
    server = client = None
    row = {"task": task, "seed": seed, "expected": expected, "timed_out": False}
    started = time.monotonic()
    end = started + timeout
    try:
        with (out / "server.log").open("w") as log:
            server = subprocess.Popen(
                [str(binary), "serve", "--tailscale=false"],
                env=env,
                stdout=log,
                stderr=log,
                start_new_session=True,
            )
            deadline = min(time.monotonic() + 15, end - 20)
            while not (root / "state" / "ev.sock").exists():
                if server.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("private server failed to start")
                time.sleep(0.1)
            client = subprocess.Popen(
                [
                    str(binary),
                    "ask",
                    "--cwd",
                    str(root / "work"),
                    "--provider",
                    "openrouter",
                    "--model",
                    MODEL,
                    "--permissions",
                    "full-access",
                    prompt,
                ],
                env=env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                start_new_session=True,
            )
            try:
                stdout, stderr = client.communicate(
                    timeout=max(0.1, started + timeout - 20 - time.monotonic())
                )
            except subprocess.TimeoutExpired:
                row["timed_out"] = True
                stop(client, deadline=end - 10)
                stdout, stderr = client.communicate(
                    timeout=max(0.01, end - 10 - time.monotonic())
                )
            row["exit"] = client.returncode
            (out / "stdout.txt").write_text(redact(stdout, key))
            (out / "stderr.txt").write_text(redact(stderr, key))
    finally:
        cleanup_errors = []
        for process, graceful, deadline in (
            (client, False, end - 10),
            (server, True, end),
        ):
            try:
                stop(process, graceful=graceful, deadline=deadline)
            except (OSError, subprocess.TimeoutExpired) as error:
                cleanup_errors.append(type(error).__name__)
        row["cleanup_errors"] = cleanup_errors
        row["wall_s"] = round(time.monotonic() - started, 3)
        events = []
        journals = list((root / "state" / "sessions").glob("*.jsonl"))
        row["journal_status"] = "missing"
        if len(journals) == 1:
            text = redact(journals[0].read_text(), key)
            (out / "journal.jsonl").write_text(text)
            row["session"] = journals[0].stem
            try:
                events = [json.loads(line) for line in text.splitlines()]
                row["journal_status"] = (
                    "complete"
                    if events and events[-1].get("type") == "turn.end"
                    else "partial"
                )
            except json.JSONDecodeError:
                row["journal_status"] = "invalid"
        if events:
            row.update(measure(events))
        answer = None
        output = (
            (out / "stdout.txt").read_text() if (out / "stdout.txt").exists() else ""
        )
        for line in output.splitlines():
            if line.startswith("ANSWER:"):
                try:
                    answer = json.loads(line[7:])
                except json.JSONDecodeError:
                    pass
        row["answer"] = answer
        row["turn_status"] = (
            events[-1].get("turn_end", {}).get("status") if events else None
        )
        row["correct"] = passed(row, answer, expected)
        # No credential is written to disk. Redact server diagnostics as well.
        log = out / "server.log"
        if log.exists():
            log.write_text(redact(log.read_text(), key))
        row["scratch"] = str(root)
        (out / "result.json").write_text(json.dumps(row, indent=2))
    if row.get("cleanup_errors"):
        raise RuntimeError(
            "private process cleanup failed; inspect result.json before starting more cases"
        )
    return row


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--binary", type=Path, required=True)
    p.add_argument(
        "--source-root", type=Path, default=Path(__file__).resolve().parents[2]
    )
    p.add_argument("--profile", default="control")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--tasks", default=",".join(TASKS))
    p.add_argument("--seeds", default="0")
    p.add_argument("--timeout", type=int, default=180)
    p.add_argument("--run", action="store_true")
    p.add_argument(
        "--disposable-vm",
        action="store_true",
        help="confirm execution inside an owned disposable microVM, not a personal host",
    )
    args = p.parse_args()
    tasks, seeds = args.tasks.split(","), [int(s) for s in args.seeds.split(",")]
    if (
        not args.run
        or not args.disposable_vm
        or not tasks
        or not seeds
        or len(set(tasks)) != len(tasks)
        or len(set(seeds)) != len(seeds)
        or not 30 <= args.timeout <= 180
        or len(tasks) * len(seeds) > 30
        or any(t not in TASKS for t in tasks)
    ):
        p.error(
            "require --run --disposable-vm, unique valid tasks/seeds, <=30 sessions and timeout 30..180"
        )
    key = os.environ.get("OPENROUTER_API_KEY", "")
    if not key:
        p.error("set OPENROUTER_API_KEY locally; do not pass it as a command argument")
    os.umask(0o077)
    args.out.mkdir(parents=True, exist_ok=False)
    binary = args.binary.resolve(strict=True)
    repo = args.source_root.resolve()
    experiment = json.loads(Path(__file__).with_name("experiments.json").read_text())
    if args.profile not in experiment["profiles"]:
        p.error("unknown experiment profile")
    profile = experiment["profiles"][args.profile]
    instructions = "\n\n".join(
        experiment["components"][c] for c in profile["components"]
    )
    sources = [
        "crates/ev-tools/src/codemode/mod.rs",
        "crates/ev-session/prompts/codemode.md",
    ]
    manifest = {
        "permissions": "full-access",
        "execution_boundary": "caller-confirmed disposable microVM",
        "model": MODEL,
        "profile": args.profile,
        "lineage": profile,
        "instructions": instructions,
        "runner_sha256": hashlib.sha256(Path(__file__).read_bytes()).hexdigest(),
        "binary": str(binary),
        "binary_sha256": hashlib.sha256(binary.read_bytes()).hexdigest(),
        "tasks": tasks,
        "seeds": seeds,
        "timeout": args.timeout,
        "source_hashes": {
            s: hashlib.sha256((repo / s).read_bytes()).hexdigest() for s in sources
        },
    }
    (args.out / "manifest.json").write_text(json.dumps(manifest, indent=2))
    for seed in seeds:
        for task in tasks:
            row = run(
                binary,
                task,
                seed,
                args.out / f"{task}-{seed}",
                args.timeout,
                key,
                instructions,
            )
            print(json.dumps(row), flush=True)


if __name__ == "__main__":
    main()
