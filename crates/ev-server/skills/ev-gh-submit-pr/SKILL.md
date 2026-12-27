---
name: ev-gh-submit-pr
description: >
  Open a GitHub pull request for the current branch, or update the one it has,
  with ev's GitHub tools. Use when asked to submit, open, or update a PR.
---

# Submit a pull request

Use `ev_github` for supported operations and `gh` for what it lacks. Git runs
in the shell. Select tools together with `mcp_select_tool` and its `tools` list.

1. Find the repository and base from the remote. Read the branch's status,
   commits, and full diff against the merge base. Stop if the branch is the
   base or has no commits. Report uncommitted changes; do not commit them
   unless asked.
2. Use `list_pull_requests` with `head: "owner:branch"` to find an open PR from
   the pushed branch. Update the matching PR instead of creating another.
3. Run the project's relevant checks, or use results from this session for the
   same commit. Never report a check that did not run.
4. Write the title and body for the whole branch. Follow the repository's
   template if it has one; otherwise say what changed, why, how it was verified,
   and what is missing. Follow the user's rules for attribution. Use the branch
   commits' `Assisted-by` trailers as evidence of contributors. Preserve
   user-supplied text, but flag anything that is now false.
5. Show the title, body, base, and draft state. Use a draft if work or checks
   are missing. Push only if the user asked for a push or a submitted pull
   request. Never force-push. Check that the remote branch is at local HEAD.
6. Call `create_pull_request` or `update_pull_request` once. Use the write result
   to report what changed. If creation names an existing PR, use that PR instead.
   If delivery is unclear, call `get_operation` with the returned `operation_id`;
   do not resend the write.

Report the URL, head SHA, draft state, and any checks you read. Do not request
reviewers unless asked.

A request to merge is enough. Select `merge_pull_request` and any tools needed
for the steps below. Read `get_pull_request` for the head, target branch, and
allowed merge methods. Keep the named head and base pinned throughout.

Only if the user made the merge depend on checks, wait with
`watch_pull_request` (pass the last `version` as `seen`) for passing checks on
that head. Merge marks a draft ready itself. If the repository runs checks
only on ready pull requests, call `mark_pull_ready` before waiting.

Call
`merge_pull_request` with the PR's `head_sha` and `item.base.ref`
as `base`. Use the method the user named, or one from `merge_methods` if none
was named. Use `checks: "passed"` if the merge depends on checks. Otherwise
omit `checks` or use `checks: "any"`. After a successful merge, report failed or missing checks on
that head in one line if replies already read show them. Do not add a check
read or a question for that report. If either write's delivery is unclear,
use `get_operation` with its operation ID; do not resend it.
