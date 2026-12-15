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

**History** opens on the current branch's commits, newest first. In a
detached checkout, it starts at `HEAD`. While visible, it checks for new
commits and local edits about every three seconds. An open Unstaged or
Staged changes reader with 512 or more changed files across both sides
rechecks its full list every twenty seconds instead, so a large worktree is
not rescanned that often; its **Refresh Changes** button rechecks
immediately. Smaller readers keep the three-second cadence.

**Unstaged changes** and **Staged changes** appear above `HEAD` when they
have files. Unstaged changes include untracked files. A partly staged file
can appear in both views: the staged patch compares `HEAD` to the index,
and the unstaged patch compares the index to the working tree. Select a row
to open its read-only diff tab. These rows aren't commits and don't appear
in commit-message search results.

Select a commit to inspect its message and changed files. **Open as tab**
keeps the commit in the workbench, with its own diff layout and reading
position. A merge commit shows its first-parent patch. In any diff tab,
use **Jump to file** to move between files. In **Split**, text selection stays
on the side where the drag started. Use **Unified** when a pane is too
narrow for both sides.

**Pull Requests** lists open and draft GitHub pull requests for the selected
worktree. The server that owns the worktree resolves its GitHub `origin` and
uses its configured repository access. The list is an inbox: selecting a row
opens that pull request in
its own movable view tab, and selecting the same row again focuses the tab
it already has. Tabs are identified by the checkout, repository and pull
number, so the same number on another machine or checkout is a different tab.
A restored tab keeps the repository it was saved with: if the checkout now
resolves elsewhere, the tab refuses the read instead of showing another
repository's pull request.
The
tab shows the conversation and inline review threads. Each written entry shows
its author and the time GitHub recorded, in the reader's local zone. The
discussion and the file threads are separate groups; a review GitHub files only
to carry inline comments is left out, while approvals, requests for changes and
written reviews stay. **Refresh** rechecks
the checkout's repository and reads the conversation again without hiding
the text or losing the reading position. If the checkout now points to a
different repository, the tab refuses that read and keeps its content.
**Start session** stages the pull request in the composer on that server.
Submitting the composer prepares the session; opening the list or reading
the conversation does not create a checkout or volume. Checks and logs are
not part of this view.

Open the [component gallery](component-gallery.md) with
`ev-view showcase --gallery changes` to try the same controls against a
synthetic repository.
