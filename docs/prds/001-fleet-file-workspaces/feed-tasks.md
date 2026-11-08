# Fleet file workspaces: feed tasks

These tasks for the [Fleet file workspaces](../001-fleet-file-workspaces.md)
product requirements document (PRD) are proposed, not shipped behavior. They
cover readable thinking, consistent feed hierarchy, and sidebar attention;
read the parent PRD and [Core tasks](core-tasks.md) first. The feed is the
viewer's display of one session, a unit of agent work owned by the ev server.

Use the [Feed visual-system contract](feed.md) for geometry, content roles,
and evidence requirements. An activity group is a run of tool calls and
thinking under one header row. A tool call is one use of a capability offered
to the model. Thinking is the model's captured reasoning text, when available.

Each task needs one source writer; read-only investigation and review may
overlap. Do not share mutable source, the Git index, or build output between
writers. Run the [Verification](verification.md) cases on a macOS development
machine. Headless geometry checks do not prove native fonts or painted output.

## T-109: Render thinking as safe, cached Markdown

**Dependencies:** No filesystem API dependency. Preserve the document behavior
of Plan mode, the viewer's plan-drafting feature, while changing feed rendering.

**Scope:** Thinking content, derived caches, rendering, shared safe document
helpers, selection, copying, and tests.

**Context:** `thinking` in [cards.rs](../../../crates/ev-view/src/cards.rs)
renders selectable plain text. Formatted thinking needs a cache keyed by
source revision as well as item identity; an immutable-message cache alone
cannot track growing text.

**Acceptance criteria:**

- Meet the complete [Thinking Markdown](feed.md#thinking-markdown) contract
  for formatting, cache lifecycle, exact source recovery, and resource safety.
- Preserve independent parent-session and child-session selection, disclosure
  choices, and paused-reader position through growth, completion,
  interruption, and truncation.
- Prove that closed traces do not reparse during unrelated updates. Bound
  large-trace work and prevent automatic remote resource loading.

## T-110: Normalize feed hierarchy and evidence surfaces

**Dependencies:** T-109 and a native comparison of filled and unfilled raw
output, as specified in the Feed visual-system contract. Review geometry
before editing it.

**Scope:** Shared activity headers, call and detail geometry, child-session
content, diff and test continuations, role typography, and local disclosures.

**Context:** The [Feed visual-system contract](feed.md) defines the remaining
H, C, T, and B finding IDs and the coordinate contract. Raw-output fill needs
comparison, not automatic removal. Semantic diff fills, user messages,
approvals, questions, and authored code fences have distinct roles.

**Acceptance criteria:**

- Give every remaining H, C, T, and B finding an explicit implemented or
  rejected disposition with evidence. Do not reintroduce completed work as
  an open task.
- Match peer columns, 20 pt ownership steps, body insets, and right edges to
  the coordinate contract.
- Preserve columns and folding policy through pending and completed edits
  and transitions between three and four tool calls.
- Apply role typography and readable metadata contrast. Neutralize local
  disclosures without recoloring navigation or deliberate mode cues.
- Compare the same raw-output fixtures with consistent low-contrast fill and
  consistent unfilled rails, then apply one shared policy by content role.
  Record the selected treatment and rejected alternative in the evidence.

## T-111: Set result attention color and investigate the question gap

**Dependencies:** Stable feed geometry for the gap investigation. The result
color change can proceed independently.

**Scope:** Sidebar **New result** color and a bounded investigation of the
reported split-pane question gap. Change gap behavior only after reproducing
it in a failing regression.

**Context:** `session_status` in
[rows.rs](../../../crates/ev-view/src/root/rows.rs) maps `Mark::Unread` to
**New result** with `theme::accent()`. The target is `theme::attention()`.
The question-gap investigation must distinguish a real two-pane failure from
a passing footer-layout characterization. A pane is one visible surface in
the workbench, the viewer's columns and tabs; the composer is its message
input.

**Acceptance criteria:**

- Make **New result** attention-blue without regressing **Question**,
  **Approval**, **Failed**, or **Offline** precedence, or hidden-descendant
  attention aggregation. Do not add a sidebar status dot or reserved slot.
- Exercise actual mixed session and file panes, split panes, long-to-short
  answer edits, the next question, focus changes, dictation-bar removal, and
  natural frame scheduling.
- Preserve a failing reproduction before changing gap behavior. If the gap
  does not reproduce, leave it unresolved; do not mask it with bottom
  alignment or force refreshes to manufacture a pass.
