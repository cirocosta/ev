"""Recompute metrics from retained journals without making model calls."""

import argparse
import json
from pathlib import Path

from run import measure, passed


def summarize(root):
    arms = []
    for manifest_path in sorted(root.glob("*/manifest.json")):
        cases = []
        for result_path in sorted(manifest_path.parent.glob("*/result.json")):
            row = json.loads(result_path.read_text())
            journal = result_path.with_name("journal.jsonl")
            invalid = False
            try:
                events = (
                    [json.loads(line) for line in journal.read_text().splitlines()]
                    if journal.exists()
                    else []
                )
            except (json.JSONDecodeError, UnicodeDecodeError):
                events = []
                invalid = True
            row["journal_status"] = (
                "invalid"
                if invalid
                else "complete"
                if events and events[-1].get("type") == "turn.end"
                else "missing_or_partial"
            )
            row["turn_status"] = (
                events[-1].get("turn_end", {}).get("status") if events else None
            )
            row["correct"] = passed(row, row.get("answer"), row["expected"])
            metrics = measure(events) if events else {}
            cases.append(
                {
                    "task": row["task"],
                    "seed": row["seed"],
                    "correct": row["correct"],
                    "wall_s": row["wall_s"],
                    "journal_status": row["journal_status"],
                    **metrics,
                }
            )
        arms.append(
            {
                "arm": manifest_path.parent.name,
                "manifest": json.loads(manifest_path.read_text()),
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
