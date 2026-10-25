# Search with the command palette

Press Cmd-K to find sessions, slash commands, application actions, and machines.
Press Cmd-P to start in the open session's Files scope. Files are workspace paths,
not a search of file contents; the other scopes do not search conversation text.

## Choose a scope

Click **All**, **Sessions**, **Commands**, **Actions**, **Machines**, or **Files**.
Ctrl-1 through Ctrl-6 select those scopes without moving focus out of the query.
The active scope has a dot and bold label. All includes everything except files.

You can also begin a query with `session:`, `command:`, `action:`, `machine:`, or
`file:`. A recognized prefix overrides the chosen scope. Clicking another scope
removes the prefix and keeps the remaining query. Unknown prefixes are ordinary
search text.

Files load from the open session's server only when you choose Files, type
`file:`, or use Cmd-P. Loading and failure messages appear in the palette. Reopen
the palette to retry a failed file listing. Without an open session, Files tells
you to open one first.

## Find and open a result

Type a name, an abbreviation, or words from its context. Every whitespace-separated
word must match the name or context, but word order does not matter. For example,
`palette mac` can find a session titled "Fix palette" on machine "mac". File
queries can include a directory, such as `src/main`.

Matching ignores case. Exact names rank first, followed by results requiring
fewer context matches. Prefixes, word starts, and contiguous text rank ahead of
abbreviations with gaps. Abbreviations use a bounded greedy alignment; compact
alignments win ties before navigation order. There is no semantic search or
spelling correction.

Matching text is highlighted. In taller windows, the selected result's detail
area shows its full context and how Enter will act. Long details can be scrolled.
Use Up and Down to move through all results, not only the visible rows; the count
shows your place.
Escape or a click outside the palette closes it.

Selecting a session, machine, or file opens it. Selecting an action runs that
action. Selecting a slash command only writes the command into the message box;
it does not execute the command. Review the message box before submitting it.

## Suggestions and live updates

An empty All query mixes session destinations, actions, commands, and machines.
Session suggestions prefer recently used open tabs and then top-level sessions.
The current session and archived sessions are omitted from empty suggestions,
but remain available when you type a query. Navigation history is viewer-local
open-tab history, not a durable record of every session you have visited.

When a machine listing changes, the palette refreshes names and context while
keeping the selected target. If that target disappears, Enter is disarmed until
you select another result or edit the query. A click held across replacement or
reordering cannot activate the item that takes the pressed row's place. File-list
arrival also preserves an existing selection. Changing the underlying session
context closes the palette,
so an old file result cannot be opened in a different session.
