# Activity groups and thinking

Two or more visible tools and thinking segments share an outer Activity header
between conversation messages. A single tool or thought renders directly, without
the header or group indentation. Inline output, diff and test details, and attached
child sessions do not increase this primary-item count. Merged shell observations
count only when visible; search uses its original visible projection.
Expanded sections retain chronological, independently virtualized rows and existing
nested tool-run folds. Questions, approvals, plans, and notes remain outside.
Headers count visible source tools and thinking segments once, and show failures and live
work even when collapsed. Sections default open; explicit collapses persist in
`Folds.activities`, independently of run and call folds. A saved collapse only takes effect while the section is a real group. Passive updates never
change that choice or scroll to new activity. Search exposes the original rows;
revealing an item opens its containing section.

Completed thinking below one second shows exact milliseconds (for example,
`35ms`); longer durations show whole seconds. Capture allows 1 MiB and 4096 delta
events per segment, and 4 MiB, 16384 delta events, and 1024 segments per turn.
Each transport delta remains capped at 4096 bytes. Raising these limits cannot
recover text omitted from older logs.

See [Session feed](feed.md) for row projection and scrolling.
