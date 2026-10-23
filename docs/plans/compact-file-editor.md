# Compact file editor

Use a single-row Conversation / filename view switch inside the session.
The active file includes its close button and a small modified dot. Full
path, machine and originating session live in a tooltip; Save stays visible,
Markdown Edit/Preview stays available, and secondary actions use an overflow
menu. Errors and unsaved-change choices appear only when needed.

Closing is editor-first: the file close button, Cmd+W and Ctrl+W must not
close the enclosing session while its file view is visible. Clean files
close immediately. Dirty GUI closes offer Save / Discard / Cancel. Vim :q
refuses dirty buffers, :q! discards, and :wq / :x save before closing. Failed
saves or typing during a save retain the editor. Returning restores the
conversation composer focus, including files entered through Changes.
Conversation switching hides rather than discards the draft.

Keep existing generation checks, remote origin and file version conflict
handling. Async saves must not steal focus from another selected session.
Use the existing deferred session focus mechanism after closing.

Verification: regression tests before the behavior change; file lifecycle,
Vim command and root shortcut tests; make fmt check test and view checks,
tests and perf; scratch installation and native screenshots, with local and
remote scratch-server smoke checks. Independent review before submission.
