"""Recompute metrics from retained journals without making model calls."""

import argparse
import json
from pathlib import Path

from run import TASKS, fixture, measure, passed, same


def summarize(root):
    arms = []
    for manifest_path in sorted(root.glob("*/manifest.json")):
        manifest = json.loads(manifest_path.read_text())
        tasks, seeds = manifest["tasks"], manifest["seeds"]
        if (
            not isinstance(tasks, list)
            or not isinstance(seeds, list)
            or not tasks
            or not seeds
            or any(t not in TASKS for t in tasks)
            or any(type(s) is not int for s in seeds)
            or len(set(tasks)) != len(tasks)
            or len(set(seeds)) != len(seeds)
            or len(tasks) * len(seeds) > 30
        ):
            raise ValueError(f"invalid or duplicate task/seed matrix: {manifest_path}")
        expected = {f"{task}-{seed}": (task, seed) for seed in seeds for task in tasks}
        for result in manifest_path.parent.glob("*/result.json"):
            if result.parent.name not in expected:
                raise ValueError(f"unexpected or duplicate case: {result}")
        cases = []
        for name, (task, seed) in expected.items():
            directory = manifest_path.parent / name
            case = {
                "task": task,
                "seed": seed,
                "correct": False,
                "wall_s": None,
                "result_status": "missing",
                "journal_status": "missing_or_partial",
            }
            try:
                row = json.loads((directory / "result.json").read_text())
                if (
                    row["task"] != task
                    or type(row["seed"]) is not int
                    or row["seed"] != seed
                    or not same(row["expected"], fixture(None, task, seed)[1])
                    or "answer" not in row
                ):
                    raise ValueError("case identity or oracle mismatch")
                case["wall_s"] = row["wall_s"]
                case["result_status"] = "complete"
            except FileNotFoundError:
                cases.append(case)
                continue
            except (OSError, ValueError, TypeError, KeyError):
                case["result_status"] = "invalid"
                cases.append(case)
                continue
            try:
                journal = directory / "journal.jsonl"
                events = (
                    [json.loads(line) for line in journal.read_text().splitlines()]
                    if journal.exists()
                    else []
                )
                row["journal_status"] = (
                    "complete"
                    if events and events[-1].get("type") == "turn.end"
                    else "missing_or_partial"
                )
                row["turn_status"] = (
                    events[-1].get("turn_end", {}).get("status") if events else None
                )
                metrics = measure(events) if events else {}
                case.update(metrics)
                case["journal_status"] = row["journal_status"]
                case["correct"] = passed(row, row.get("answer"), row["expected"])
            except (OSError, ValueError, TypeError, KeyError, AttributeError):
                case["journal_status"] = "invalid"
            cases.append(case)
        arms.append(
            {
                "arm": manifest_path.parent.name,
                "manifest": manifest,
                "cases": cases,
                "correct": sum(c["correct"] for c in cases),
                "failed_programs": sum(len(c.get("program_errors", [])) for c in cases),
                "requests": sum(c.get("requests", 0) for c in cases),
                "first_program_ok": sum(
                    c.get("first_program_ok") is True for c in cases
                ),
                "program_tasks": sum(
                    c.get("first_program_ok") is not None for c in cases
                ),
            }
        )
    return arms


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    args = parser.parse_args()
    print(json.dumps(summarize(args.root), indent=2))


if __name__ == "__main__":
    main()
