"""Writes the synthetic journals of docs/ev-desk/captures/scenarios.toml.

usage: parity-journals.py NAME DIRECTORY

Writes DIRECTORY/<session id>.jsonl, the layout of a server's
`$EV_STATE/sessions`, and prints the session id. The journals are
deterministic and hold only invented content, so a paired capture shows
the same session in both viewers.
"""

import json
import sys
from datetime import datetime, timedelta, timezone

CWD = "/Users/dev/work/atlas"

LONG_PROMPT = (
    "The nightly import job has started to fail on roughly one run in five, always in "
    "the `reconcile` step, and always with a different customer. I have looked at the "
    "logs for two days and I cannot see a pattern.\n\n"
    "What I know so far:\n"
    "- the failure is a unique constraint violation on `ledger_entries(account_id, period)`\n"
    "- it only happens when two workers pick up accounts of the same tenant\n"
    "- it never happens locally, even with the production dump\n"
    "- the retry always succeeds, which is why nobody noticed for so long\n\n"
    "Please find the cause, show me the evidence before you change anything, and then "
    "make the smallest fix that is safe. If a test can pin the behavior down, add it. "
    "Do not touch the migration files, and keep the public function names as they are "
    "because the billing service imports them."
)

LONG_ANSWER = """\
I found the cause, fixed it, and pinned it with a test. The short version: `reconcile` \
reads the current period, then inserts, with no lock between the two, so two workers on \
the same tenant can both see "no entry yet" and both insert.

## What happens

1. Worker A reads `ledger_entries` for the account and finds nothing.
2. Worker B does the same, a few milliseconds later.
3. Both insert. The second insert violates `ledger_entries(account_id, period)`.

It needs two accounts of one tenant in flight at once, because `pickBatch` groups by \
tenant. That is why a local run, which uses one worker, never fails.

## Evidence

| Run | Workers | Same tenant | Failures |
|---|---:|---|---:|
| local, production dump | 1 | n/a | 0 of 40 |
| local, `-workers 4` | 4 | yes | 9 of 40 |
| local, `-workers 4` | 4 | no (sharded) | 0 of 40 |
| staging, last 14 nights | 4 | yes | 3 of 14 |

The `-workers 4` run reproduces it on a laptop, which is the check I would trust most.

## The change

`reconcile` now does the insert as `INSERT ... ON CONFLICT (account_id, period) DO \
UPDATE`, so the loser of the race updates the row instead of failing. The two writes \
carry the same amounts, so the result does not depend on who wins.

```go
const upsert = `INSERT INTO ledger_entries (account_id, period, amount)
VALUES ($1, $2, $3)
ON CONFLICT (account_id, period) DO UPDATE SET amount = EXCLUDED.amount`
```

> The retry that hid this still exists. I left it, because it also covers real network \
errors, but it no longer fires for this case.

## What I did not do

- I did not change the migration files, as you asked.
- I did not add a lock. A lock would also work, but it serializes a whole tenant for a \
race that one statement removes.
- I did not touch `pickBatch`. Grouping by tenant is fine once the write is idempotent.

Run `go test ./internal/ledger/... -race -count=20` to see the new `TestReconcileRace` \
pass 20 times. Before the change it failed on the third run.
"""

DENSE_CLOSING = (
    "Fixed. `reconcile` now upserts, so the loser of the race updates the row instead of "
    "failing, and `TestReconcileRace` pins it: it passes 20 times with `-race`. I left the "
    "migrations and the public names alone."
)


class Journal:
    def __init__(self, sid: str, cwd: str, permissions: str = "full-access") -> None:
        self.sid = sid
        self.seq = 0
        self.t = datetime(2026, 11, 14, 9, 0, 0, tzinfo=timezone(timedelta(hours=1)))
        self.lines: list[dict] = []
        self.n = 0
        self.event(
            "session",
            session={
                "id": sid,
                "cwd": cwd,
                "created": self.t.isoformat(),
                "settings": {
                    "provider": "codex",
                    "model": "gpt-6.1-sol",
                    "effort": "medium",
                    "permissions": permissions,
                },
            },
        )

    def ident(self) -> str:
        self.n += 1
        return f"{int(self.sid[:8], 16) ^ self.n:08x}" + self.sid[8:]

    def event(self, kind: str, **body: object) -> None:
        self.seq += 1
        self.t += timedelta(seconds=2)
        self.lines.append(
            {"seq": self.seq, "time": self.t.isoformat(), "type": kind, **body}
        )

    def message(self, **message: object) -> None:
        self.event("message", message=message)

    def turn(self, prompt: str):
        inp, turn = self.ident(), self.ident()
        self.event("input", input={"id": inp, "text": prompt, "mode": "queue"})
        self.event("turn.start", turn_start={"id": turn})
        self.message(role="user", text=prompt, input=inp)
        return turn

    def call(self, name: str, arguments: dict, result: str, facts=None, text=None):
        call_id = "call_" + self.ident()
        message: dict = {
            "role": "assistant",
            "tool_calls": [{"id": call_id, "name": name, "arguments": arguments}],
        }
        if text:
            message["text"] = text
        self.message(**message)
        tool: dict = {"role": "tool", "text": result, "tool_call_id": call_id}
        if facts:
            tool["facts"] = facts
        self.message(**tool)

    def shell(self, command: str, output: str, code: int = 0) -> None:
        shell_id = f"sh{self.n + 1}"
        body = json.dumps(
            {"id": shell_id, "running": False, "exit_code": code, "output": output}
        )
        facts = {
            "shell": {
                "id": shell_id,
                "exit_code": code,
                "duration_ms": 412,
                "output_bytes": len(output),
                "output_lines": output.count("\n"),
            }
        }
        self.call("shell", {"action": "run", "command": command}, body, facts)

    def read(self, path: str, body: str) -> None:
        numbered = "\n".join(
            f"{i}: {line}" for i, line in enumerate(body.split("\n"), 1)
        )
        self.call("read_file", {"path": path}, numbered)

    def edit(self, path: str, old: str, new: str) -> None:
        facts = {
            "edit": {
                "path": path,
                "added": new.count("\n") + 1,
                "removed": old.count("\n") + 1,
            }
        }
        self.call(
            "edit_file",
            {"path": path, "old_string": old, "new_string": new},
            f"edited {path}",
            facts,
        )

    def answer(self, turn: str, text: str) -> None:
        self.message(role="assistant", text=text)
        self.event(
            "turn.end",
            turn_end={
                "id": turn,
                "status": "done",
                "usage": {"input_tokens": 18432, "output_tokens": 912},
            },
        )

    def write(self, directory: str) -> None:
        with open(f"{directory}/{self.sid}.jsonl", "w") as out:
            out.writelines(
                json.dumps(line, separators=(",", ":")) + "\n" for line in self.lines
            )


RECONCILE_OLD = """\
	var existing Entry
	err := tx.QueryRow(ctx, selectEntry, account, period).Scan(&existing)
	if errors.Is(err, pgx.ErrNoRows) {
		_, err = tx.Exec(ctx, insertEntry, account, period, amount)
		return err
	}
	if err != nil {
		return err
	}
	_, err = tx.Exec(ctx, updateEntry, amount, account, period)
	return err"""

RECONCILE_NEW = """\
	_, err := tx.Exec(ctx, upsert, account, period, amount)
	return err"""


def dense() -> Journal:
    j = Journal("d3a0f1c2b4e5461f8a7b9c0d1e2f3a40", CWD)
    turn = j.turn(LONG_PROMPT)
    j.read(
        f"{CWD}/internal/ledger/reconcile.go",
        "package ledger\n\nfunc Reconcile(ctx context.Context, tx pgx.Tx, account int64, "
        "period string, amount Money) error {\n" + RECONCILE_OLD + "\n}",
    )
    j.shell(
        "rg -n 'ledger_entries' --glob '!migrations' .",
        "internal/ledger/reconcile.go:31:\tselectEntry = `SELECT * FROM ledger_entries WHERE account_id = $1`\n"
        "internal/ledger/reconcile.go:35:\tinsertEntry = `INSERT INTO ledger_entries (account_id, period, amount)`\n"
        "internal/ledger/batch.go:12:// pickBatch groups accounts by tenant so a worker keeps its cache warm\n",
    )
    j.read(
        f"{CWD}/internal/ledger/batch.go",
        "package ledger\n\n// pickBatch groups accounts by tenant.",
    )
    j.shell(
        "git log --oneline -8 -- internal/ledger",
        "a41c9e2 ledger: group the batch by tenant\n7bd0e13 ledger: add the retry around reconcile\n"
        "2e55f08 ledger: first version of reconcile\n",
    )
    j.shell(
        "go test ./internal/ledger/... -workers 4 -count=40",
        "--- FAIL: TestImport (0.31s)\n    import_test.go:58: reconcile: ERROR: duplicate key value violates "
        'unique constraint "ledger_entries_account_id_period_key"\nFAIL\n',
        1,
    )
    j.edit(f"{CWD}/internal/ledger/reconcile.go", RECONCILE_OLD, RECONCILE_NEW)
    j.edit(
        f"{CWD}/internal/ledger/reconcile_test.go",
        "func TestReconcile(t *testing.T) {",
        "func TestReconcileRace(t *testing.T) {\n\tt.Parallel()\n\tfor range 20 {\n"
        "\t\tgo reconcileOnce(t)\n\t}\n}\n\nfunc TestReconcile(t *testing.T) {",
    )
    j.shell(
        "go test ./internal/ledger/... -race -count=20",
        "ok  \tgithub.com/example/atlas/internal/ledger\t6.412s\n",
    )
    j.answer(turn, DENSE_CLOSING)
    return j


def answer() -> Journal:
    j = Journal("a11ce0ffb4e5461f8a7b9c0d1e2f3a42", CWD)
    turn = j.turn("Summarize how the ledger package is laid out.")
    j.answer(
        turn,
        "The ledger package has `reconcile.go` for the write path, `batch.go` for "
        "picking accounts, and `import_test.go` for the nightly import.",
    )
    turn = j.turn(
        "Explain the root cause of the failing nightly import, with the evidence."
    )
    j.shell(
        "go test ./internal/ledger/... -workers 4 -count=40",
        "--- FAIL: TestImport (0.31s)\nFAIL\n",
        1,
    )
    j.answer(turn, LONG_ANSWER)
    return j


def long_composer() -> Journal:
    j = Journal("c0ffee11b4e5461f8a7b9c0d1e2f3a41", CWD)
    turn = j.turn("What does `pickBatch` do?")
    j.answer(
        turn,
        "`pickBatch` takes the accounts due tonight and groups them by tenant, so one "
        "worker handles one tenant's accounts in order and keeps its cache warm.",
    )
    return j


JOURNALS = {"dense": dense, "answer": answer, "composer": long_composer}


def main() -> int:
    if len(sys.argv) != 3 or sys.argv[1] not in JOURNALS:
        print(
            f"usage: parity-journals.py {{{'|'.join(JOURNALS)}}} DIRECTORY",
            file=sys.stderr,
        )
        return 2
    journal = JOURNALS[sys.argv[1]]()
    journal.write(sys.argv[2])
    print(journal.sid)
    return 0


if __name__ == "__main__":
    sys.exit(main())
