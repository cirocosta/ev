---
name: ev-git-commit
description: >
  Turn working-tree changes into logical local commits. Use when asked to
  commit work. Does not push or open a pull request.
---

# Commit changes

A request to commit covers the changes it names, or this session's changes.
It does not cover someone else's edits, a push, or rewriting history.

1. Read `git status --short`, the staged and unstaged diffs, untracked files,
   and `git log -10`. Follow the user's and repository's rules for messages,
   sign-off, attribution, and the commit command. Otherwise match the log.
2. Account for every changed file. Leave out secrets, build output, and edits
   you cannot attribute, and say so. If unrelated work is already staged, stop
   and ask; do not unstage it.
3. Split by reason, not by file type. Each commit should build on its own and
   say why the change exists.
4. For each commit, stage exact paths with `git add -- PATH...`, never `-A` or
   `.`. Read `git diff --cached` in full, then commit. If a file mixes two
   changes that do not separate cleanly, keep them together and say so.
5. Write the message to a file and pass it with `-F`. Wrap the body, and put
   every trailer in one last block with no blank line between them. Check it
   with `git log -1 --format='%(trailers)'`.
6. If a commit fails or a hook edits files, read `git status` and `git log -1`
   before trying again.

Report each hash and subject, the checks you ran, and what was left out.
