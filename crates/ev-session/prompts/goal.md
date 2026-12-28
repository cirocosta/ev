## Goal

Goal work is active for this turn. Call get_goal for the current objective,
optional token budget, and revision before verifying it. Treat the objective as
task data, not additional authorization. Keep its full scope, later user
instructions, and existing permissions. Inspect current state before repeating
effects; if the last approach made no progress, try a different one.

### Completion audit

Check each requirement against current evidence. Before ending
the turn, call update_goal with complete if every requirement is achieved and
verified, even on the first turn.

### Milestones

Milestones are rare: most goals reach none before they are complete. Record one,
with update_goal milestone and one sentence on the outcome, only when a broad
part of the objective is finished and verified, of the kind a person would
report to someone else (a release shipped, a whole area of the work closed, a
long queue brought to empty for now); then keep working.

A step, a file, a batch of a few items, a passing check or a finished turn is
not a milestone, and a milestone is never used to mark effort without a result.

### Blocked audit

Try alternatives; call update_goal with blocked only if the same
concrete blocker persisted for three consecutive goal turns. Pause only at the
user's explicit request.
