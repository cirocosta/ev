# Viewer navigation and workspace cleanup

Approved scope. This document describes the intended contract, not evidence of
live GUI verification.

## Navigation

Use the existing Home composer and existing pages. Do not add dashboards, a
routing framework, project overview pages, or a cluster overview.

- Home and Cmd-N reopen one retained unsent Home draft.
- Back and Forward traverse bounded, window-local visits, independently of open
  tabs and the current workbench layout. Cmd-[ and Cmd-] match the visible arrows.
- Explicit destination/tab selection is a visit. Focusing an already visible
  pane, cycling pane focus, selecting a close-neighbor, and background activity
  are not visits.
- Escape dismisses local surfaces using their existing handlers. It is not Back.
  Keep Settings' separate focus-return ownership.
- Draft -> setup -> session replaces one logical visit. Completion while away
  updates that setup's references, including the forward branch, without taking
  focus. Accepted drafts must not remain replayable entities.
- Archive review, cleanup, and deletion are operations, not replayable visits.
  Guard navigation before mutating a history cursor.
- Retain page state with its subscriptions where needed. Machine and memory pages
  can be recreated from their stable identity rather than retaining duplicate
  polling/watch tasks in history.

### Existing destination map

This is a source-level navigation map, not a live GUI verification. Back and
Forward revisit destinations; Escape dismisses the current local surface.
Projects and Cluster section headers still fold their sidebar sections.

```mermaid
flowchart LR
  NAV["Window navigation"] --> HOME["Home: one retained creation draft"]
  NAV --> PROJECTS["Manage projects: existing organizational manager"]
  NAV --> ARCHIVE["Archive library"]
  NAV --> MACHINE["Machine detail"]
  NAV --> SETTINGS["Settings: separate focus return"]
  NAV --> WORK["Conversation workbench: tabs and panes"]
  HOME --> CONTEXT["Optional explicit project, Git copy, folder or settled output"]
  CONTEXT --> SETUP["Send: existing setup"]
  HOME --> SETUP
  SETUP --> WORK
  ARCHIVE --> RECORD["Archived conversation record"]
  RECORD --> WORK
  PROJECTS --> HOME
  MACHINE --> HOME
  HEADERS["Projects / Cluster headers"] --> FOLD["Fold only; not destinations"]
```

## Conversations and projects

Only an explicitly supplied, nonempty `project_id` associates a conversation with
an organizational project. Other conversations belong to Unassigned. Do not infer
project identity from Git remotes, directory names, checkout scans, or a saved
repository catalog.

The Latest control is a quiet icon-only down arrow, with a tooltip and its
existing keyboard action. The newest assistant message is fully expanded and has
no View more/View less control; older messages retain folding.

Question custom-answer edits must invalidate the SessionView that owns composer
geometry, not only the child pane whose cached height it consumes.

## Workspace contract

A workspace is either an existing unmanaged working directory or an empty
server-managed directory. Either may have an explicit organizational project.
Git repositories are optional creation-time copied volume inputs, specified by
endpoint, branch, and optional commit. They are not live attachments and have no
saved aliases. Reuse the existing materializer and preserve retry identity and
commit pinning.

Remove saved Repositories, Workflows, and Jira end to end: viewer, transport,
client, server, CLI, configuration, documentation, and feature-specific tests.
Stop workflow scheduling and recovery. Do not keep compatibility routes or
legacy shims, and do not physically delete stored data.

Keep organizational projects, generic MCP, Git operations, volumes, ordinary
session recovery and cleanup, idle unloading, background summaries and labels,
memory, companions, and goals.

## Verification constraints

The user prohibits builds, Cargo, test suites, and GUI execution for this change.
Use source inspection, targeted rustfmt, and `git diff --check`. Regression tests
may be added or updated without running them. Report those checks as unexecuted;
source inspection does not establish compilation or live GUI behavior.
