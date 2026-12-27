---
name: ev-gh-review-pr
description: >
  Review a GitHub pull request for real defects with ev's GitHub tools. Use
  when asked to review, audit, or check a PR. Posts only when asked.
---

# Review a pull request

Use the `ev_github` MCP tools for everything on GitHub, not `gh`. Git runs in
the shell. Enable the tools together, with several `mcp_select_tool` calls in
one response: `get_pull_request`, `list_pull_files`, `get_checks`,
`submit_review`, and `get_operation`. If they are missing or refuse the
repository, report the exact error and stop.

1. Read the pull request and its checks. Record the head and base SHAs; every
   finding is about that head. Do not repeat points already in the discussion.
2. Read every page of `list_pull_files` with `patches: true`. Read an omitted
   patch by its `path`.
3. Read the code around the changes, its callers, and its tests at that head.
   Use the checkout if it is clean and at the head SHA. Otherwise fetch the
   pull request's head and read files with `git show SHA:PATH`; do not switch
   branches or touch local edits.
4. Look for wrong behavior, lost data, races, unsafe input, broken
   compatibility, and missing tests for risky paths. Leave out style. Run
   relevant tests only if the checkout is at the head.
5. Try to disprove each finding against the code. Keep it only if you can name
   the input or state that triggers it, and what goes wrong.
6. Present the findings, worst first: severity, `path:line`, trigger, effect,
   and fix. Say which checks ran and what you could not read. If nothing is
   wrong, say that.

Post only if the user asked for it. Make one `submit_review` call with a short
summary, the head SHA as `commit_id`, the base SHA you reviewed against as
`base_sha`, and the findings as inline `comments`.
Put a finding outside the diff in the summary. Use `REQUEST_CHANGES` for a
defect that should block the merge, `APPROVE` only if asked and checks pass, and
`COMMENT` otherwise. On your own pull request use `COMMENT`. If the head or
base changed, review the new diff before posting. If the outcome is unclear, call
`get_operation` with the same id; do not send it again.
