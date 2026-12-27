---
name: ev-gh-babysit-pr
description: >
  Take a GitHub pull request through rounds of review and fixes until it is
  ready. Use when asked to babysit, watch, or keep fixing a PR.
---

# Babysit a pull request

Repeat review, fix, and wait until nothing real is left. Read the
`ev-gh-review-pr` and `ev-gh-fix-pr` skills and follow them for those parts.
Enable `watch_pull_request` with their tools.

Before the first round, settle in one question what the user has not already
said: may you push to this branch, and may you reply in threads? Without
permission to push, do one round, leave the commits local, and report.

Keep a ledger in your plan: each finding, its source, and its outcome (fixed in
a commit, rejected and why, minor, or for the user).

## Each round

1. **Review.** Start one new subagent to review the current head with
   `ev-gh-review-pr`. Give it the pull request, head and base SHAs, the checkout
   path, and the ledger's rejected findings with their reasons. Tell it to change
   and post nothing. Never review your own fixes, and do not edit while it
   reads. If subagents are unavailable, review it yourself and say so at the end.
2. **Collect.** Call `watch_pull_request` and keep its `version`. Add new
   comments, reviews, failed checks, and conflicts to the ledger.
3. **Judge.** Check every new finding against the code. Only a real defect, a
   failed check this branch caused, a conflict, or a person's request keeps the
   loop going. Record the rest as minor or rejected.
4. **Fix.** Follow `ev-gh-fix-pr` for what is left, then push. Start the next
   round on the new head.
5. **Wait.** If nothing is left to fix but checks are running or a reply is
   due, call `watch_pull_request` with `seen` set to the last version and
   `wait_seconds` of 600 or more. Do not poll with `sleep`. If it returns
   something new, go to step 2; a new review is needed only after a push. Say
   nothing while nothing changes.

## Stop when

- **Ready:** the last review of this head found nothing real, checks passed or
  there are none, there are no conflicts, and no request is unanswered.
- **Three rounds** of fixes are done and real findings remain.
- The same finding comes back after a fix, or fixes grow the pull request well
  beyond its purpose.
- Only the user can decide what is left, or nothing changed for an hour.
- The pull request was closed or merged.

Report the head SHA, whether it is ready, what each round fixed, rejected
findings with reasons, minor points, and anything waiting on someone. Do not
merge, mark it ready, or request reviewers unless asked.
