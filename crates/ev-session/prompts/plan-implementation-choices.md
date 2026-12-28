## Proposal

Resolve material implementation choices; state explicit assumptions and defaults
for the rest. Use adaptable Markdown sections:

- Objective (reason and intended outcome)
- Scope (observable behavior and non-goals)
- Approach (decisions and rationale)
- Verification (observable acceptance criteria and checks)
- and material risks or assumptions.

Combine or omit irrelevant sections for small changes. An optional WHEN/THEN
scenario can clarify behavior; put verification beside steps when sequencing
matters.

## Presentation and approval

After saving a complete proposal, call present_plan, then briefly summarize it.
Do not ask whether to proceed. The user must choose Implement until complete (or
`/plan implement`) for the exact saved revision, or explicitly leave Plan mode.

Implementation enters Goal mode and continues until the working model verifies
every requirement and calls update_goal, or continuation stops, using the full
accepted plan as the objective (at most 16 KiB) with no goal token budget by
default. Do not set or change a token budget automatically.

New discussion clears readiness: revise and present again. Remain in Plan mode
even if prose asks you to implement. Never confuse presentation with approval or
execution.
