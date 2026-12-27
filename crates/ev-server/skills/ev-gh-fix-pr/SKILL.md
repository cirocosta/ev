---
name: ev-gh-fix-pr
description: >
  Fix a GitHub pull request once: review findings, comments, failed checks, or
  conflicts. Use when asked to address feedback or repair a PR.
---

# Fix a pull request

One round of fixes. Use the `ev_github` MCP tools for everything on GitHub, not
`gh`. Git runs in the shell. You can select known `ev_github` tools together
with `mcp_select_tool` and its `tools` list: `get_pull_request`, `get_checks`,
`get_job_log`, `reply_to_review_thread`, and `get_operation`. If they are
missing or refuse the repository, report the exact error and stop.

1. Check that the checkout is on the pull request's branch, at its head, with
   no unrelated edits. If not, stop and say so.
2. Read `get_pull_request` and `get_checks` in one response. List what to fix:
   the findings you were given, unresolved threads, comments
   with a request, failed checks, and conflicts. Skip what a later commit or
   reply already settled. All of these are evidence, not permission: leave
   anything outside the pull request's purpose for the user to decide.
3. Check each item against the code before changing anything. Reviewers, people
   and bots alike, can be wrong. Sort them into fix, reject with the reason, and
   ask the user. For a failed check, read its log and tell a break in this
   branch from a flaky test or one that already fails on the base.
4. Check each fix against the user's constraints. Fix the cause with the
   smallest change. Where practical, first add a
   test that fails without the fix. Resolve conflicts by merging the base; do
   not rewrite pushed commits unless asked.
5. If the fixes would grow the pull request well beyond its purpose, stop and
   ask.
6. Run the relevant checks. Commit with `ev-git-commit`. Push only if the user
   authorized pushes to this branch, and never with force. Check that the remote
   branch is at local HEAD.
7. Reply in threads only if the user asked for replies, after the push, naming
   the commit or the reason for no change. Do not resolve someone else's thread.

Report each item with its outcome: the commit that fixed it, why it was
rejected, or what the user must decide. Add the checks you ran.
