Update a working goal using the id and revision from `get_goal`, called before
verifying the current objective.

- Use `complete` only after checking every requirement against current evidence.
- Use `milestone` rarely, with one sentence on the outcome, when a broad part of
  the objective is finished and verified (not a step, a batch or a turn); the
  goal keeps working without resetting token usage.
- Use `blocked` only when the same concrete blocker persisted for three
  consecutive goal turns despite alternatives.
- Use `paused` only at the user's explicit request.

Give the evidence or reason. This does not interrupt the turn. Direct calls only.
