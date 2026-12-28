Schedule a self-contained task in a child session and return its handle
promptly. Children start with no context and may delegate.

One shared tree budget defaults to 50 active subagents, not a ceiling. A
positive integer `max_active_subagents` on a new task changes it for the whole
tree; lowering cancels nothing.

Results arrive automatically at safe turn boundaries; a report over 8 KiB
arrives clipped, and `session_read` with `report=true` reads the rest.

## Wait

Omit `task` to wait: `session` names one owned child, `sessions` several, and
neither means every owned child whose result is undelivered. A wait returns when
any awaited child finishes, and names it. Cancel, steering, or peer mail ends it
early. If none finishes within one hour, the wait returns without stopping any
child.

## Options

- On a new task, `model=inherit` copies this turn’s model and any provider or
  effort not supplied explicitly.
- `action=stop` asks an owned child to end its turn with a report,
  waits up to 30 seconds for it, then interrupts the child; `now=true`
  interrupts at once.
  Its result says which happened.
- `action=models` lists provider choices.
- `owns` and `excludes`, with a new task, list up to 16 short items the child
  must answer and must leave alone; its report begins with a line per owned
  item, and the delivery names each owned item whose exact text the report
  lacks.
