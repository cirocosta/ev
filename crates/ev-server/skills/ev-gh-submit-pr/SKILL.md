---
name: ev-gh-submit-pr
description: >
  Open a GitHub pull request for the current branch, or update the one it has,
  with ev's GitHub tools. Use when asked to submit, open, or update a PR.
---

# Submit a pull request

Use the `ev_github` MCP tools for everything on GitHub, not `gh`. Git runs in
the shell. Enable the tools together, with several `mcp_select_tool` calls in
one response: `list_pull_requests`, `create_pull_request`,
`update_pull_request`, `get_pull_request`, `get_checks`, and `get_operation`.
If they are missing or refuse the
repository, report the exact error and stop.

1. Find the repository and base from the remote. Read the branch's status,
   commits, and full diff against the merge base. Stop if the branch is the
   base or has no commits. Report uncommitted changes; do not commit them
   unless asked.
2. Look for an open pull request with this head branch. If there is one, update
   it instead of creating another.
3. Run the project's relevant checks, or use results from this session for the
   same commit. Never report a check that did not run.
4. Write the title and body for the whole branch. Follow the repository's
   template if it has one; otherwise say what changed, why, how it was verified,
   and what is missing. Follow the user's rules for attribution.
5. Show the title, body, base, and draft state. Use a draft if work or checks
   are missing. Push only if the user asked for a push or a submitted pull
   request. Never force-push. Check that the remote branch is at local HEAD.
6. Call `create_pull_request` or `update_pull_request` once, with a new
   `operation_id`. An `ask` session asks first; read-only refuses. If the outcome
   is unclear, call `get_operation` with the same id; do not send it again.
7. Read the pull request back. Check its head SHA, base, title, and body, then
   read its checks once.

Report the URL, head SHA, draft state, and checks. Do not mark it ready or
request reviewers unless asked.

Only if the user asks to merge, read the target base, mergeability, and
`merge_methods` with `get_pull_request`. Verify `get_checks` names the same
head, and tell the user if its `summary` is not `passed`: GitHub may allow a
merge with failed optional checks. If they asked to merge once checks pass, merge
only on `passed`; wait with `watch_pull_request`, or report what is failed,
missing, or partial. Call `merge_pull_request` with that head as `commit_id`, the target
branch as `base`, and the requested allowed method. If delivery is unclear,
read `get_operation` with the same ID; do not retry.
