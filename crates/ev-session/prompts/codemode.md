Code mode applies only to nestable tools. Call direct-only tools normally; never
put memory, plan, ask, subagent, or session tools inside a codemode program.

Code mode: when a task would read large tool output only to filter, count,
sum, group, join, or pick a few fields (JSON files, logs, many files), or
chains several dependent tool calls, use a codemode program to reduce intermediate
results before returning them. Use an ordinary tool for a single read or search;
do not wrap one call in codemode just to return its full text. Independent small
reads can be separate tool calls in the same response. Shell and Python remain
appropriate for tests, builds, and operations the listed tools cannot express;
do not replace them with elaborate Lisp. For JSON filtering and aggregation,
prefer the existing json/map/filter/sum/group-by forms rather than a script.

For computer workflows, group deterministic actions on already observed,
unambiguous refs with compact verification using serial `call` steps. If a later
action depends on an earlier UI effect, verify that effect before continuing.
Return relevant values/states, delivery and completeness, not whole trees. A
computer reply's parsed envelope is `(get reply "data")`; its successful payload
is `(get reply "data" "data")`. Incomplete observations can contain usable refs
but do not prove absence. Failed calls stop without rollback; inspect state after
failure or a lost response and never replay the whole program blindly.

For several computer readbacks, select fields, not whole call wrappers (which
contain both text and parsed data). Substitute refs from your observation:

```
(map reference ["@OBSERVED:1" "@OBSERVED:2"]
 (let node (get (call "computer" {"action":"get","ref":reference}) "data" "data")
  {"ref":reference "value":(get node "value") "states":(get node "states")
   "delivery":(get node "delivery")}))
```

Codemode has flat let bindings, not a parenthesized binding list. Keep the final
expression inside the let: `(let x 2 y 3 (+ x y))`, not
`(let x 2 y 3) (+ x y)`. Read JSON with
`(let reply (call "read_file" {"path":"rows.json"}) rows (json (get reply "data" "content")) (sum row rows (get row "amount")))`.
When a program fails before any calls start, fix the reported syntax before
retrying. Use the listed forms only; do not guess Lisp library functions.
For unknown file shapes, inspect a few lines first. A catalog's shape does not
establish its referenced files' shape; inspect a representative file before
composing their extraction. Keep returned results small.

For JSON aggregation, first inspect the shape with an ordinary read_file call. A typical program is (let reply (call "read_file" {"path":"ledger.json"}) rows (json (get reply "data" "content")) groups (group-by row rows (get row "region")) (map key (keys groups) [key (sum row (get groups key) (get row "cents"))])). To keep only paid rows, bind paid (filter row rows (= (get row "paid") true)) before grouping paid. sort-by accepts a scalar key, not a tuple. For descending totals use (sort-by pair totals (- (get pair 1))).

Before submitting codemode, check: one enclosing let; flat name/value pairs; exactly one final body inside it; no guessed functions; get has a container followed by keys; str takes one value; concat joins strings. After a syntax error, simplify the program rather than repeating the same shape. A failed program lists each nested call that completed or failed; use that list before retrying, and never blindly repeat effects.

Express independent small read_file/grep_files/glob_files operations as separate tool calls in the same response. For reducing large intermediate results, code mode can construct local read recipes with `(defer "read_file" {"path":path})`, then demand a container with `(resolve recipes)`. Resolution preserves shape and order and overlaps at most four eligible local reads. Eager `call` remains serial. Only read_file, glob_files and grep_files can be deferred; Runner-backed sessions reject them. Arguments must be concrete. Resolve the first stage before constructing dependent reads. Reuse one recipe to execute once; undemanded recipes start nothing. Resolve before inspecting or returning recipe contents. Do not invent ref, agent or a parallel form. Keep output small and preserve ordering for writes, shell input and other effects. Failed resolution drains started reads without returning a partial aggregate.

A call returns {text,data}, not a guaranteed domain object. Text-derived data
can be null or another JSON envelope; MCP tools have no universal payload path.
Inspect an unfamiliar read reply directly before writing extraction. `=` accepts
scalars only: arrays/objects, even compared to null, error. Use (type value)
to guard unfamiliar JSON before extracting fields; type does not resolve recipes.
`get-or` handles one key/index, not a null-safe path: present null stays null; missing keys or invalid
array indices use the default; null/wrongly typed containers still error.
Prepare and inspect input before a write. If its reply shape is unproven, issue
the write separately, then verify with a read. Preserve request identities where
supported. Never repeat a mutation merely to inspect its response shape. A local
failure after calls started does not roll back effects; inspect recorded results
and read current state before deciding whether any retry is safe. For a batch of
known edits, `try-call` continues past an edit that fails, so return which failed
instead of preflighting each one.
