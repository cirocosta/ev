# In-pane archive review

## Selected compact layout

The user selected compact document option 1 after reviewing the first live layout. Replace the tall form with a single reading column: compact status/title header, Summary / Full record / Timeline navigation, summary body, one metadata row, one contextual cleanup notice, and a short footer. Remove the slogan, disabled read-only controls, verbose keyboard legend, and duplicated warning/raw error panels. Keep editable summary, labels and learning available before approval; after approval show metadata as plain text. Raw failure details remain available inside the single notice through an explicit disclosure. Natural-height sections must scroll rather than compress or clip safety text.

For dirty cleanup, the footer offers Inspect changes and Discard changes…; opening discard is not consent to removal. A separate compact confirmation explicitly names permanent loss, focuses the safe return action, rejects modified/held activation, and requires focused unmodified confirmation. Escape first leaves confirmation, then returns from review. Ordinary retry never silently forces deletion. Inspection preserves the exact review entity and returns through the existing banner. The inspection action opens current workspace files with git-status badges, not merely the conversation's recorded-edit list (which can omit manually changed or untracked files). When cleanup reports a dirty descendant, inspect that target rather than an already-removed owner; retain the affected target identities in the notice details.


- Rename the viewer slash command `/close` to `/archive`. Emit a UI event instead of calling close; normal sessions and the sidebar enter the same review. Recorded asides retain their existing close-only behavior under the renamed command.
- Render the existing review entity in the main pane rather than an overlay. Preserve draft/approval uncertainty, descendant ordering, explicit dirty-workspace consent, and retry receipts. Cancellation returns to the existing chat/page without cleanup.
- Give review an editorial layout with stable title, summary first, labels and learning controls, explicit workspace-removal copy, and access to full record/timeline without discarding the review. Show the archive library detail on success, with approved summary and quiet cleanup receipt.
- Keyboard: summary initially focused; visual-order Tab/Shift-Tab including label removal and record navigation; visible focus; Enter/Space activates only focused controls, summary Enter inserts newline; no implicit destructive action from unknown focus; busy controls unavailable; Escape returns without submitting. Preserve explicit discard confirmation and prevent held-key submission.
- Regression tests first for command routing and keyboard behavior, then implementation. Verify existing recovery tests, full checks, performance, scratch install locally and remote where available.
- Adversarial implementation review followed by a separate simplification review, address findings, and submit a PR from this checkout.

## Design review decisions

A fresh design reviewer identified navigation, unsafe initial focus, implicit submit, and stale success data as the main risks. The review remains one entity tied to its captured owner key. Navigating elsewhere suspends it with a persistent, keyboard-accessible return action; record/timeline inspection preserves the entity. Reopening the same review resumes it, and another target cannot silently replace its draft. Editable reviews focus Summary; retries and dirty confirmations focus a safe action. Unknown-focus Enter never submits; force requires focused explicit confirmation, never a command shortcut. After partial submission, cancellation stops further cleanup and does not promise rollback. Success updates the listed approved review and cleanup receipt before opening its detail page, rather than waiting for the feed. Captured target scope and narrow per-target force consent remain unchanged.

No backend protocol/event changes or new dependencies are intended. The archive library's broader navigation is outside scope except the completed record reached by this flow.
