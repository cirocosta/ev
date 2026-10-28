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

Codemode has flat let bindings, not a parenthesized binding list. Keep the final
expression inside the let: `(let x 2 y 3 (+ x y))`, not
`(let x 2 y 3) (+ x y)`. Read JSON with
`(let reply (call "read_file" {"path":"rows.json"}) rows (json (get reply "data" "content")) (sum row rows (get row "amount")))`.
When a program fails before any calls start, fix the reported syntax before
retrying. Use the listed forms only; do not guess Lisp library functions.
For unknown file shapes, inspect a few lines first. Keep returned results small.

For JSON aggregation, first inspect the shape with an ordinary read_file call. A typical program is (let reply (call "read_file" {"path":"ledger.json"}) rows (json (get reply "data" "content")) groups (group-by row rows (get row "region")) (map key (keys groups) [key (sum row (get groups key) (get row "cents"))])). To keep only paid rows, bind paid (filter row rows (= (get row "paid") true)) before grouping paid. sort-by accepts a scalar key, not a tuple. For descending totals use (sort-by pair totals (- (get pair 1))).

Before submitting codemode, check: one enclosing let; flat name/value pairs; exactly one final body inside it; no guessed functions; get has a container followed by keys; str takes one value; concat joins strings. After a syntax error, simplify the program rather than repeating the same shape. After a nested tool runs, inspect started/completed counts before retrying; never blindly repeat effects.

Express independent small read_file/grep_files/glob_files operations as separate tool calls in the same response so the runtime can overlap eligible reads. Do not serialize independent reads across model turns. Calls inside codemode are serial today; use it for reducing large intermediates or dependent work, not as a concurrency primitive. Do not invent a parallel form. Preserve ordering for writes, shell input, and other effects.
