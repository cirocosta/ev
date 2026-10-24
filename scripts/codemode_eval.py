#!/usr/bin/env python3
"""Paid, real-model comparison of sessions with and without code mode.

Each arm is an `ev` binary with a private server. Tasks use deterministic
synthetic data in fresh directories, so answers are checked exactly. The
script reads each session journal for wall time, model requests, tokens,
and tool calls. It uses the Codex login of the machine; nothing runs
unless --run is given. Standard library only.

    uv run scripts/codemode_eval.py --arm control=/path/to/main/ev \\
        --arm codemode=/path/to/branch/ev --models gpt-6.1-sol,gpt-6-luna \\
        --repeat 2 --out /tmp/evcm/report.json --run
"""

import argparse
import json
import os
import random
import shutil
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

FORMAT = "Finish with exactly one final line: ANSWER: <compact JSON>."
HINT = " Prefer the codemode tool to compose tool calls and reduce data locally."


def ledger(root, rng):
    rows = [
        {
            "id": i,
            "status": rng.choice(["paid", "open", "void"]),
            "customer": f"c{rng.randrange(40):02d}",
            "amount": rng.randrange(100, 100000) / 100,
        }
        for i in range(1200)
    ]
    (root / "ledger.json").write_text("[\n" + ",\n".join(json.dumps(r) for r in rows) + "\n]\n")
    paid = [r for r in rows if r["status"] == "paid"]
    totals = {}
    for r in paid:
        totals[r["customer"]] = totals.get(r["customer"], 0) + r["amount"]
    top = sorted(totals, key=lambda c: -totals[c])[:3]
    prompt = (
        'In ledger.json, consider rows whose status is "paid". Report their count, '
        "their total amount rounded to 2 decimals, and the 3 customers with the "
        'largest paid totals, largest first. Answer as {"count":N,"total":X,"top":["c01","c02","c03"]} with customer ids only.'
    )
    return prompt, {"count": len(paid), "total": round(sum(r["amount"] for r in paid), 2), "top": top}


def regions(root, rng):
    revenue = {}
    (root / "orders").mkdir()
    for part in range(24):
        rows = []
        for _ in range(50):
            row = {
                "region": rng.choice(["north", "south", "east", "west", "central"]),
                "sku": f"s{rng.randrange(300)}",
                "qty": rng.randrange(1, 20),
                "price": rng.randrange(100, 5000) / 100,
            }
            revenue[row["region"]] = revenue.get(row["region"], 0) + row["qty"] * row["price"]
            rows.append(row)
        (root / "orders" / f"part-{part:02d}.json").write_text(
            "[\n" + ",\n".join(json.dumps(r) for r in rows) + "\n]\n"
        )
    ranked = sorted(revenue, key=lambda r: -revenue[r])
    prompt = (
        "The orders/ directory holds JSON files of order rows. Across all of them, "
        "compute revenue (qty times price) per region. Report every region with its "
        'revenue rounded to 2 decimals, largest first, as {"regions":[["name",revenue],...]}.'
    )
    return prompt, {"regions": [[r, round(revenue[r], 2)] for r in ranked]}


def logs(root, rng):
    services = ["auth", "billing", "search", "mail", "queue", "web"]
    weights = [3, 7, 2, 5, 4, 6]
    errors = {}
    lines = []
    for i in range(6000):
        service = rng.choices(services, weights)[0]
        level = rng.choices(["INFO", "WARN", "ERROR"], [80, 12, 8])[0]
        if level == "ERROR":
            errors[service] = errors.get(service, 0) + 1
        lines.append(f"2026-10-01T{i // 3600 % 24:02d}:{i // 60 % 60:02d}:{i % 60:02d}Z {level} service={service} request={rng.randrange(10**6)}")
    (root / "service.log").write_text("\n".join(lines) + "\n")
    ranked = sorted(errors, key=lambda s: -errors[s])
    if errors[ranked[1]] == errors[ranked[2]]:
        return logs(root, rng)
    prompt = (
        "Count ERROR lines per service in service.log. Report the two services with "
        'the most errors and their counts, most first, as {"top":[["service",count],...]}.'
    )
    return prompt, {"top": [[s, errors[s]] for s in ranked[:2]]}


def small(root, rng):
    rows = [{"id": f"r{i}", "score": rng.randrange(50, 100)} for i in range(24)]
    (root / "small.json").write_text(json.dumps(rows, indent=1) + "\n")
    prompt = 'Which ids in small.json have a score above 90? Answer as {"ids":[...]} sorted ascending.'
    return prompt, {"ids": sorted(r["id"] for r in rows if r["score"] > 90)}


TASKS = {"ledger": ledger, "regions": regions, "logs": logs, "small": small}


def same(answer, expected):
    if isinstance(expected, float) or isinstance(answer, float):
        return isinstance(answer, (int, float)) and abs(answer - expected) <= 0.011
    if isinstance(expected, list):
        return isinstance(answer, list) and len(answer) == len(expected) and all(map(same, answer, expected))
    if isinstance(expected, dict):
        return isinstance(answer, dict) and answer.keys() == expected.keys() and all(same(answer[k], v) for k, v in expected.items())
    return answer == expected


def server(binary, state):
    home = state / "home"
    home.mkdir(parents=True, mode=0o700)
    os.chmod(state, 0o700)
    os.chmod(home, 0o700)
    settings = home / "settings.json"
    settings.write_text('{"tailscale": false}\n')
    os.chmod(settings, 0o600)
    env = dict(os.environ, EV_STATE=str(state), EV_HOME=str(home), TZ="UTC")
    log = open(state / "server.log", "w")
    process = subprocess.Popen([binary, "serve", "--tailscale=false"], env=env, stdout=log, stderr=log)
    for _ in range(100):
        if (state / "ev.sock").exists():
            return process, env
        time.sleep(0.1)
    process.kill()
    sys.exit(f"server for {binary} did not start; see {state / 'server.log'}")


def journal(state, session):
    for path in state.rglob("*"):
        if path.is_file() and session in str(path) and path.suffix in ("", ".jsonl", ".json", ".log"):
            try:
                events = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
            except (json.JSONDecodeError, UnicodeDecodeError):
                continue
            if events and events[0].get("type") == "session":
                return events
    return []


def measure(events):
    times = [datetime.fromisoformat(e["time"].replace("Z", "+00:00")) for e in events if e.get("type") in ("turn.start", "turn.end")]
    calls, tools, nested, failed_programs = [], {}, {}, 0
    for e in events:
        m = e.get("message") or {}
        if m.get("role") == "assistant" and m.get("call"):
            calls.append(m["call"].get("usage", {}))
        for call in m.get("tool_calls") or []:
            tools[call["name"]] = tools.get(call["name"], 0) + 1
        if e.get("type") == "codemode.call":
            name = e["codemode_call"]["call"]["name"]
            nested[name] = nested.get(name, 0) + 1
    programs = {c["id"] for e in events for c in (e.get("message") or {}).get("tool_calls") or [] if c["name"] == "codemode"}
    for e in events:
        m = e.get("message") or {}
        if m.get("tool_call_id") in programs and m.get("failed"):
            failed_programs += 1
    return {
        "wall_s": round((max(times) - min(times)).total_seconds(), 3) if len(times) >= 2 else None,
        "requests": len(calls),
        "input_tokens": sum(u.get("input_tokens", 0) for u in calls),
        "cached_tokens": sum(u.get("cached_input_tokens", u.get("cache_read_tokens", 0)) for u in calls),
        "output_tokens": sum(u.get("output_tokens", 0) for u in calls),
        "tools": tools,
        "nested": nested,
        "failed_programs": failed_programs,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--arm", action="append", required=True, help="NAME=EV_BINARY; append :hint to encourage code mode")
    parser.add_argument("--models", default="gpt-6.1-sol,gpt-6-luna")
    parser.add_argument("--tasks", default=",".join(TASKS))
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--first", type=int, default=0, help="first repetition index, which seeds the data")
    parser.add_argument("--effort", default="low")
    parser.add_argument("--permissions", default="full-access", choices=["full-access", "ask"],
                        help="ask: ev ask denies every approval, so effects such as shell commands fail")
    parser.add_argument("--root", default="/tmp/evcm", help="short path: it holds server sockets")
    parser.add_argument("--out", required=True)
    parser.add_argument("--run", action="store_true", help="start paid sessions")
    args = parser.parse_args()
    if not args.run:
        sys.exit("refusing to start paid sessions without --run")
    root = Path(args.root)
    os.umask(0o077)
    arms = []
    for spec in args.arm:
        name, _, binary = spec.partition("=")
        binary, _, hint = binary.partition(":")
        arms.append((name, binary, hint == "hint"))
    plan = [(t, m, r, a) for r in range(args.first, args.first + args.repeat) for t in args.tasks.split(",") for m in args.models.split(",") for a in range(len(arms))]
    # alternate arms within each cell so drift in provider latency spreads evenly.
    plan.sort(key=lambda p: (p[2], p[0], p[1], (p[3] + p[2]) % len(arms)))
    servers = {}
    results = []
    try:
        for name, binary, _ in arms:
            state = root / name
            shutil.rmtree(state, ignore_errors=True)
            servers[name] = (state, *server(binary, state))
        for task, model, rep, arm in plan:
            name, binary, hint = arms[arm]
            state, _, env = servers[name]
            work = root / "work" / f"{name}-{task}-{model}-{rep}"
            shutil.rmtree(work, ignore_errors=True)
            work.mkdir(parents=True)
            prompt, expected = TASKS[task](work, random.Random(f"{task}-{rep}"))
            prompt = f"{prompt} {FORMAT}{HINT if hint else ''}"
            started = time.monotonic()
            done = subprocess.run(
                [binary, "ask", "--cwd", str(work), "--provider", "codex", "--model", model,
                 "--effort", args.effort, "--permissions", args.permissions, prompt],
                env=env, capture_output=True, text=True, timeout=900,
            )
            session = next((w for w in done.stderr.split() if len(w) == 32 and all(c in "0123456789abcdef" for c in w)), "")
            answer = None
            for line in reversed(done.stdout.splitlines()):
                if line.startswith("ANSWER:"):
                    try:
                        answer = json.loads(line.removeprefix("ANSWER:").strip())
                    except json.JSONDecodeError:
                        pass
                    break
            if task == "small" and isinstance(answer, dict) and isinstance(answer.get("ids"), list):
                # "ascending" is ambiguous for ids like r12 and r6; compare the set.
                answer = {"ids": sorted(map(str, answer["ids"]))}
            row = {
                "arm": name, "task": task, "model": model, "rep": rep, "session": session,
                "exit": done.returncode, "correct": same(answer, expected),
                "client_s": round(time.monotonic() - started, 3), "answer": answer, "expected": expected,
                **measure(journal(state, session)),
            }
            results.append(row)
            print(json.dumps({k: row[k] for k in ("arm", "task", "model", "rep", "correct", "wall_s", "requests", "input_tokens", "output_tokens", "tools", "nested")}), flush=True)
            Path(args.out).write_text(json.dumps(results, indent=1))
    finally:
        for state, process, env in servers.values():
            process.terminate()
            process.wait(timeout=30)


if __name__ == "__main__":
    main()
