# Viewer compatibility

The Rust viewer in `ev-desk` ships as `ev-view`. Use the
[viewer guide](../ev-view/README.md) for day-to-day work. This page
covers differences that matter when moving from the earlier viewer.

## Workspace and commands

- [Workspace](../ev-view/workspace.md) supports vertical and horizontal
  splits. Files, Details and the [timeline](session-profiler.md) open in
  tabs. If ev cannot read a saved workbench, it starts without those tabs
  and sets the unreadable record aside before writing a replacement.
- The sidebar puts approvals and questions first, then running sessions.
  Unread and failed idle sessions have no separate sort priority.
- The [command palette and slash commands](../ev-view/commands.md) cover
  different actions. Recovery Drafts, Manage projects and Connect machine
  are unavailable. The slash commands `/new`, `/compact`, `/fold` and
  `/unfold` are also unavailable. Use Home to start a session.
- The machine page shows host charts and memory. It does not list
  providers, projects or sessions. The inbox shows up to 50 notifications.
  Open the session to answer a question. The notification sound setting
  is saved, but the viewer does not play notification sounds.

## Messages and plans

- [Home](../ev-view/composer.md) accepts inline source references. A
  directory mention works in place. The old folder-copy action is absent.
  Choose permissions before creating the session. Use the composer to
  change model and effort. Voice uses the microphone on the viewer Mac
  even when the session runs elsewhere.
- [Search](../ev-view/feed.md) covers prompts, answers and tool output.
  It excludes diffs and review comments. The viewer has no review-comment
  submission mode. Compact groups activity across sessions and leaves
  turns open.
- [Goal editing](../ev-view/planning.md) has its own editor. The objective
  appears as plain text. [Forks](../ev-view/forks.md) record their origin
  as a note without a navigation link. Reopen the source session to
  recover a saved fork request.
- The [archive](../ev-view/panels.md) menu can retry unfinished cleanup.
  The archive Review and Execution timeline actions are unavailable.
  Retrying cleanup does not authorize discarding a dirty workspace.

## Files and images

- [File tabs](../ev-view/documents.md) include Edit, Split and Preview.
  Markdown images must be relative paths to raster files inside the
  workspace. Remote URLs, absolute paths and skill assets show alt text.
- You can annotate a local image on Home. Start a session to create a
  blank [canvas](../ev-view/canvas.md). Its output is 1024 by 640 pixels.
  You can move and edit labels. Other marks cannot be moved or restyled
  after drawing. The canvas has no resize handles, zoom or pan.
- The [terminal](../ev-view/terminal.md) runs with the server account's
  access, independently of the model's permissions. It omits the old
  persistent footer.

## Migration evidence

The [archived comparison](https://github.com/cirocosta/ev/blob/bb4a734ba4a8532587b1d0dcbbab76ff6dc13376/docs/ev-desk/parity.md)
links the ten original scenario tables, test names, capture notes and
design decisions. Their status counts describe the migration. Test files
have since moved and many of the listed gaps have closed.

For a fresh comparison, [the capture script](../../scripts/parity-capture.sh)
builds the old viewer from the [reference commit](reference) and uses the
[scenario manifest](captures/scenarios.toml). Keep changes to the reference
in a separate commit that explains the change in baseline.

Use [the smoke test](smoke.md) for launch and restart checks. Scripted
captures alone cannot verify native text composition, clipboard behavior,
dictation in other applications, display timing on a lower-end Mac, or
persistence across a full working session.
