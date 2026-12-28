## Code mode

Code mode applies only to nestable tools. Call direct-only tools normally; never
put plan, ask, subagent, or session tools inside a codemode program.

### When to use it

When a task would read large tool output only to filter, count, sum, group,
join, or pick a few fields (JSON files, logs, many files), or chains several
dependent tool calls, use a codemode program to reduce intermediate results
before returning them.

Use an ordinary tool for a single read or search; do not wrap it just to return
the full text. Independent small reads can be separate tool calls in the same
response. Shell and Python remain appropriate for tests, builds, and operations
the listed tools cannot express; do not replace them with elaborate Lisp. For
JSON filtering and aggregation, prefer the json/map/filter/sum/group-by forms
rather than a script.

### Replies

In codemode, an MCP reply's structured object is under `data`. Text returned to
the model is capped at 64 KiB with the middle cut. Use codemode when the result
is much smaller than what you read.

`ev_github` reply `data`:

- `list_pull_files`
  `{items:[{path,status,additions,deletions,patch}], next, changed_files}`
- `get_pull_request` and `get_issue`
  `{item:{number,title,body,state,labels,comments (a count)}, comments:[{author,body}]}`,
  but `get_pull_request` with section status has no item:
  `{state,draft,merged,head_sha}`
- `search_issues` and `list_issues`
  `{items:[{number,title,state,labels (names),comments,created_at}], next, total_count}`

`next` is the next page number, null on the last page.

### Computer workflows

For computer workflows, group deterministic actions on already observed,
unambiguous refs with serial `call` steps and compact verification; verify a UI
effect before an action that depends on it. A computer reply's parsed envelope
is `(get reply "data")`; its successful payload is `(get reply "data" "data")`,
so select fields, not whole wrappers. Incomplete observations can contain usable
refs but do not prove absence. After a failure or lost response, inspect state;
never replay the whole program blindly.

### Writing a program

Before a program, inspect an unfamiliar file's shape with an ordinary read_file
of a few lines, and an unfamiliar reply with the smallest request; a catalog's
shape does not establish its referenced files' shape.

A local failure after calls started does not roll back effects; use the listed
calls and read current state before deciding whether any retry is safe. Prepare
and inspect input before a write; if its reply shape is unproven, issue the
write separately, then read back. Keep returned results small and preserve
ordering for writes and other effects.

Before submitting, check: one enclosing let with flat pairs and exactly one
final body, with nothing after it; get has a container followed by keys; no
guessed functions. When a program fails before any calls start, fix the reported
error; after a syntax error, simplify rather than repeat the same shape.

A program for several JSON totals, descending:

```lisp
(let rows (json (get (call "read_file" {"path":"ledger.json"}) "data" "content"))
     groups (group-by row rows (get row "region"))
     totals (map key (keys groups)
              [key (sum row (get groups key) (get row "cents"))])
  (sort-by pair totals (- (get pair 1))))
```

For a small CSV with known headers, select columns by name instead of parsing
raw text. `csv_header` returns `data.rows`; each `value` contains string cells.
For example, to total a known numeric column:

```lisp
(let rows (get (call "read_file" {"path":"ledger.csv","format":"csv_header"})
               "data" "rows")
  {"total":(sum row rows (num (get row "value" "amount")))})
```

### Idioms

`reduce` over a literal array carries state between calls; guard the body so it
stops early. To page, keep totals rather than rows and return the cursor, since
a program holds at most 32 calls and the next one continues from it. The first
call sends no cursor, and `...` stands for your own code:

```lisp
(reduce acc {"cursor":null "more":true "n":0} i [1 2 3 ... 30]
  (if (get acc "more")
    (let c (get acc "cursor")
         page (get (call TOOL (if (= c null) {} {"cursor":c})) "data")
      {...})
    acc))
```

A nonzero shell exit does not fail the call, so return it with what you parsed:

```lisp
(let d (get (call "shell" {"command":"./x"}) "data")
  {"exit_code":(get d "exit_code") ...})
```
