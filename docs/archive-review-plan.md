# In-pane archive review

- Rename the viewer slash command `/close` to `/archive`. Emit a UI event instead of calling close; normal sessions and the sidebar enter the same review. Recorded asides retain their existing close-only behavior under the renamed command.
- Render the existing review entity in the main pane rather than an overlay. Preserve draft/approval uncertainty, descendant ordering, explicit dirty-workspace consent, and retry receipts. Cancellation returns to the existing chat/page without cleanup.
- Give review an editorial layout with stable title, summary first, labels and learning controls, explicit workspace-removal copy, and access to full record/timeline without discarding the review. Show the archive library detail on success, with approved summary and quiet cleanup receipt.
- Keyboard: summary initially focused; visual-order Tab/Shift-Tab including label removal and record navigation; visible focus; Enter/Space activates only focused controls, summary Enter inserts newline; no implicit destructive action from unknown focus; busy controls unavailable; Escape returns without submitting. Preserve explicit discard confirmation and prevent held-key submission.
- Regression tests first for command routing and keyboard behavior, then implementation. Verify existing recovery tests, full checks, performance, scratch install locally and remote where available.
- Adversarial implementation review followed by a separate simplification review, address findings, and submit a PR from this checkout.

## Design review decisions

A fresh design reviewer identified navigation, unsafe initial focus, implicit submit, and stale success data as the main risks. The review remains one entity tied to its captured owner key. Navigating elsewhere suspends it with a persistent, keyboard-accessible return action; record/timeline inspection preserves the entity. Reopening the same review resumes it, and another target cannot silently replace its draft. Editable reviews focus Summary; retries and dirty confirmations focus a safe action. Unknown-focus Enter never submits; force requires focused explicit confirmation, never a command shortcut. After partial submission, cancellation stops further cleanup and does not promise rollback. Success updates the listed approved review and cleanup receipt before opening its detail page, rather than waiting for the feed. Captured target scope and narrow per-target force consent remain unchanged.

No backend protocol/event changes or new dependencies are intended. The archive library's broader navigation is outside scope except the completed record reached by this flow.
