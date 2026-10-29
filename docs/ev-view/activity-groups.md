# Activity groups and thinking

Thinking and tools share an outer Activity header between conversation messages.
Expanded sections retain chronological, independently virtualized rows and existing
nested tool-run folds. Questions, approvals, plans, and notes remain outside.
Headers count visible source tools and thinking segments once, and show failures and live
work even when collapsed. Sections default open; explicit collapses persist in
`Folds.activities`, independently of run and call folds. Passive updates never
change that choice or scroll to new activity. Search exposes the original rows;
revealing an item opens its containing section.

Completed thinking below one second shows exact milliseconds (for example,
`35ms`); longer durations show whole seconds. Capture allows 1 MiB and 4096 delta
events per segment, and 4 MiB, 16384 delta events, and 1024 segments per turn.
Each transport delta remains capped at 4096 bytes. Raising these limits cannot
recover text omitted from older logs.

See [Session feed](feed.md) for row projection and scrolling.
