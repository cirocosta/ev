---
name: ev-gh-submit-pr
description: >
  Open a GitHub pull request for the current branch, or update the one it has,
  with ev's GitHub tools. Use when asked to submit, open, or update a PR.
---

# Submit a pull request

Use the `ev_github` MCP tools for everything on GitHub, not `gh`. Git runs in
the shell. You can select known `ev_github` tools together with `mcp_select_tool`
and its `tools` list: `search_issues`, `create_pull_request`,
`update_pull_request`, `get_pull_request`, `get_checks`, and `get_operation`.
If they are missing or refuse the repository, report the exact error and stop.

1. Find the repository and base from the remote. Read the branch's status,
   commits, and full diff against the merge base. Stop if the branch is the
   base or has no commits. Report uncommitted changes; do not commit them
   unless asked.
2. Use `search_issues` with `kind: "pull"` and `query: "is:open head:<branch>"`
   to look for an open pull request with this head branch. Confirm the head
   repository and branch with `get_pull_request`; update the matching pull
   request instead of creating another.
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
6. Call `create_pull_request` or `update_pull_request` once, with a new
   `operation_id`. An `ask` session asks first; read-only refuses. If the outcome
   is unclear, call `get_operation` with the same id; do not send it again.
7. Read the pull request back even if the user supplied the title and body.
   Verify the head SHA, base, title, and body. For a submission without a merge,
   read `get_checks` alongside `get_pull_request` and verify it names that head.

Report the URL, head SHA, draft state, and any checks you read. Do not request
reviewers unless asked.

A request to merge is enough. Select `merge_pull_request` and any tools needed
for the steps below. Read `get_pull_request` for the head, target branch, and
allowed merge methods. Keep the named head and base pinned throughout.

Only if the user made the merge depend on checks, wait with
`watch_pull_request` (pass the last `version` as `seen`) for passing checks on
that head. If it is a draft, read `get_pull_ready_context` and call `mark_pull_ready`
just before merging, after any wait for checks. If the repository runs checks only on ready pull requests,
mark it ready before waiting instead. The merge request also covers marking it ready.

Call
`merge_pull_request` with the PR's `head_sha` as `commit_id` and `item.base.ref`
as `base`. Use the method the user named, or one from `merge_methods` if none
was named. Use `checks: "passed"` if the merge depends on checks. Otherwise
omit `checks` or use `checks: "any"`. After a successful merge, report failed or missing checks on
that head in one line if replies already read show them. Do not add a check
read or a question for that report. If either write's delivery is unclear,
use `get_operation` with its operation ID; do not resend it.
