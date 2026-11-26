# Repository Changes

From a host session, open **+** → **Changes**, press Cmd-Shift-C, or
type `/changes`. Changes reviews Git on the session's machine. You can
also run `ev view review [DIRECTORY]` to open a local directory.

Click the repository name to switch checkouts on the same machine.
The picker suggests repositories in the starting directory and directly
inside it, including named Git inputs. Enter a path relative to the
starting directory or an absolute path for a deeper checkout. If the
starting directory has no Git worktree, Changes opens the picker. The
workspace tab keeps the selected checkout when it restores, and commit
tabs stay pinned to their original repository.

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

**Pull Requests** lists open and draft GitHub pull requests for the selected
worktree. The server that owns the worktree resolves its GitHub `origin` and
uses its configured repository access. Select a row to read the conversation
and inline review threads. **Start session** stages the selected pull request
in the composer on that server. Submitting the composer prepares the session;
opening the list or reading the conversation does not create a checkout or
volume. Checks and logs are not part of this view.

Open the [component gallery](component-gallery.md) with
`ev-view showcase --gallery changes` to try the same controls against a
synthetic repository.
