---
name: triage-issues
description: Prioritize and label open cirocosta/ev issues against the product's pillars, and ask the owner for decisions where the next step is unclear. Use when asked to triage, prioritize, or relabel issues.
---

# Triage issues

Goal: every open issue has one priority, one kind, and its areas, so the
owner can filter `label:P1` for the next work and `label:needs-decision`
for the questions waiting on them.

## Pillars

Weigh every call against these, in order:

1. Smooth: high frame rate, low input latency, no main-thread stalls.
2. Remote-first: works well across machines, slow links, many clients.
3. Durable: session state (journal, delegation, memory) is never lost or wrong.

## Labels

- Priority, exactly one:
  - `P0`: now. Data loss, a broken core flow, or a felt regression on a pillar. Expect almost none.
  - `P1`: next. Concrete bugs with clear impact, hot-path perf, remote reliability, and measurements that unblock latency work.
  - `P2`: later. Contained polish, edge cases with workarounds, test asks.
  - `P3`: someday. Proposals, research, and work blocked on outside evidence.
- Kind, exactly one: `bug`, `perf`, `feature`, `research`, `tracking`, `quality`.
- Area, one or two: `area:desk`, `area:server`, `area:session`, `area:protocol`,
  `area:cli`, `area:remote`, `area:memory`, `area:provider`, `area:tools`.
- Pillar, zero or more: `smooth`, `remote-first`.
- Status, as needed: `needs-decision`, `needs-info`, `blocked`, `maybe-done`.
- Keep `ux` (found while dogfooding) and `keyboard`.

## Procedure

1. Snapshot every open issue with body and comments
   (`gh issue view N --json number,title,body,labels,comments`) into a scratch
   directory on disk, not `/tmp`.
2. Split the issues into batches of about 8, and give each batch to a
   reviewer with this file. Reviewers read every comment: later comments,
   often `[dot]`'s, refine or replace the original scope. They check the
   code at `origin/main` with `git show` and `git grep` only. They never
   build or test, and they never write to GitHub.
3. Each reviewer writes one JSON verdict per issue: priority, kind, areas,
   pillars, status, rationale, next step, evidence (`file:line`, a PR, or a
   comment link), related issues, and an optional comment.
4. Calibrate across batches before changing anything:
   - P1 holds only what you would start next.
   - Overlapping issues get one question in one place.
   - Before filing or closing anything, check whether the owner or `[dot]`
     already said how they want it tracked.
5. Apply the labels with `gh issue edit --add-label`. Validate the label names first.
6. Post a comment only when an issue mixes separable problems, its body and
   comments disagree, or it needs an owner choice. Give concrete options and
   a recommendation, and add `needs-decision`. Start the comment with the
   identity line.
7. Never close an issue during triage. Propose the close in a comment and
   let the owner decide.

## Report

Give counts per priority, the P1 list in a suggested order, and the issues
waiting on the owner.
