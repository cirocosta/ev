# Repository Changes

Run `ev view review [DIRECTORY]` from a local checkout. In a host
session, open the pane's **+** menu and choose **Repository Changes**
to review its checkout on the same machine. A subdirectory opens the
whole Git worktree. The session's **Changes** tab still shows that
session's Net and Steps.

Click the repository name to switch checkouts on the same machine.
The picker suggests repositories in the starting directory and directly
inside it, including named Git inputs. Enter a path relative to the
starting directory or an absolute path for a deeper checkout. Commit
tabs keep their original repository when you switch.

**Compare** defaults to `main` and `HEAD` when available. Choose Base and
Head to compare their committed trees. The copy icon copies a command
with their full commit IDs. Refresh resolves the selected refs again.
Uncommitted edits stay out of the comparison. Renames appear as an addition
and a deletion.

**History** shows commits reachable from branches and HEAD. Search
matches commit messages across that history. Select a commit to inspect
its message and changed files. **Open as tab** keeps the commit in the
workbench, with its own diff layout and reading position. A merge
commit shows its first-parent patch.

**Commit walk** starts with the oldest commit reachable from Head
beyond Base. Use the arrows to step through the range and **Jump to file**
to navigate the stack. Choose a closer Base for ranges above 4,096
commits. In **Split**, text selection stays on the side where the drag
started. Use **Unified** when a pane is too narrow for both sides.

Open the [component gallery](component-gallery.md) with
`ev-view showcase --gallery changes` to try the same controls against a
synthetic repository.
