---
name: ev-gh-review-pr
description: >
  Review a GitHub pull request for real defects with ev's GitHub tools. Use
  when asked to review, audit, or check a PR. Posts only when asked.
---

# Review a pull request

Use the `ev_github` MCP tools for everything on GitHub, not `gh`. Git runs in
the shell. You can select the known tools together with `mcp_select_tool` and
its `tools` list: `get_pull_request`, `list_pull_files`, `get_checks`,
`submit_review`, and `get_operation`. If they are missing or refuse the
repository, report the exact error and stop.

1. In one response, call `get_pull_request` and the first page of
   `list_pull_files` with `patches: true`. Record the head and base SHAs; every
   finding is about that head. Do not repeat points already in the discussion.
2. In one response, request only the remaining `list_pull_files` pages with
   `patches: true`, one page per result. Reuse checks already in the PR reply,
   or call `get_checks` for missing or failed checks. Read an omitted patch by
   its `path`. If output is cut, read the cut range again when possible and
   list any files left unread. In the checkout, use `git diff BASE...HEAD`:
   `base_sha` is GitHub's recorded base SHA, not necessarily the live tip or merge base.
   `get_pull_request` reports the merge base separately as `merge_base_sha`.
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
