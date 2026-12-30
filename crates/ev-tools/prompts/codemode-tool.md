Run one bounded Lisp expression that composes tools and reduces their data
locally; only the final value returns to you. Prefer it when a task chains
several tool calls or would otherwise read large intermediate output (filter,
count, sum, group, join, pick fields). Use ordinary tools for one simple call.

## Syntax

- JSON literals; bare names are variables; `;` starts a comment.
- `{"k": expr ...}` (colons and commas optional) and `[expr ...]` build objects
  and arrays.

This is a small expression language, not Common Lisp, Clojure, Python, or
JavaScript; use only the forms below. Return a small summary, never raw file
contents: a result over 1 MiB fails the program, and one over 64 KiB loses its
middle.

No `get-in`, `lambda`, `def`, closures, mutation, imports, `%`, `mod`, `min`,
`max`, `first`, or `last`.

`(let a 2 b (+ a 3) {"sum": (+ a b)})` has flat name/value pairs followed by ONE
final expression, all INSIDE the same parentheses; no binding list. Nothing
changes in place: a bare `(sort-by ...)` before the body fails, so bind its
result or make it the body. For several effectful steps use
`(do expr ... final-value)`.

## Forms

- `(if cond then else)`
- `(and a b)`
- `(or a b)`
- `(map item array expr)`
- `(filter item array pred)`
- `(reduce acc init item array expr)`
- `(sum item array number-expr)`
- `(sort-by item array key)`
- `(group-by item array string-key)` returns `{key: [items]}`.

Conditions must be booleans; `and`/`or` take exactly two expressions. `sort-by`
is stable; its keys are uniformly numbers or uniformly strings, not arrays; use
`(- number)` for descending. `map` binds each element, not its index. Object
literal keys are constant; use `(object key-expr value ...)` for computed keys.

## Functions

Zero or more `(defn name (a b) body)` forms may come BEFORE the one final
expression; call one as `(name x y)`. A function has one body, sees only its
parameters (not the caller's variables), may call itself or any other function
to a depth of 1000, and is not a value: pass data, never a function.

Use one for a recursive walk or a repeated step, as in

```lisp
(defn depth (v)
  (if (= (type v) "array")
    (+ 1 (reduce m 0 x v (let d (depth x) (if (> d m) d m))))
    0))
(depth [1 [2 [3]]])
```

Prefer `map`/`filter`/`reduce` for a flat loop.

## Builtins

Objects and arrays:

- `(list v...)`
- `(object "k" v ...)`
- `(get container key-or-index...)`
- `(get-or container key default)`
- `(has container key)`
- `(assoc object "k" v)` returns a new object
- `(len v)`
- `(type v)`
- `(keys object)`

Numbers:

- `(+ a b...)` `(- a b)` `(- a)` `(* a b...)` `(/ a b)`
- `(round n [decimals])` `(floor n)` `(ceil n)`
- `(num v [default])` reads a number or numeric text such as `"+05.50"` or
  `"1e3"`, else errors or returns default

Comparison:

- `(= a b)` `(< a b)` `(> a b)` `(<= a b)` `(>= a b)` `(not b)`

Strings and sequences:

- `(json string)`
- `(str v)`
- `(concat strings-or-arrays...)`
- `(split string non-empty-sep)`
- `(join strings sep)`
- `(contains string-or-array v)`
- `(slice array-or-string start [end])`
- `(reverse array)`
- `(flatten array)` one level

Tool calls:

- `(call "tool" args-object)`
- `(try-call "tool" args-object)`
- `(defer "tool" args-object)`
- `(resolve value)`

Details:

- `len` and `slice` count a string's UTF-8 bytes: `(len "日本語")` is 9.
- `get` errors on a missing key; use `get-or` when a key may be absent.
- `=` takes scalars only: comparing arrays/objects, even to null, errors; guard
  unfamiliar JSON with `(= (type value) "object")`, not `(= value null)`.
- `type` returns `"null"`, `"boolean"`, `"number"`, `"string"`, `"array"`, or
  `"object"`.
- `str` converts ONE value.
- `get-or` takes one key/index, not a path: missing keys and invalid indices use
  the default, present null stays null, null or wrongly typed containers error;
  `(get object "key" default)` is not a default.

## call

`call` returns `{"text":..., "data":...}` and runs serially unless a `map` body
makes exactly one unconditional independent `ev_github` call with a literal tool
name and arguments using only the map item and outer bindings, in a program with
no `defer` or `resolve`. Batched reads may start before an earlier item fails,
and any failing read can stop the map.

### read_file

Plain `read_file` data: `{content (unnumbered, exact), path, start_line,
end_line, total_lines, truncated}`; in a program it reads the whole file by
default; `start_line` and `line_count` select a window with no 2000-line cap; a
window over 2 MiB fails the call, naming the file's line count, and a file over
16 MiB cannot be read at all, so use `shell`. Only a direct plain read cuts a
line over 4 KiB.

With format `"csv_header"`, get `data.rows` instead of `data.content`: each row
has `start_line`, `end_line`, and `value` (an object of strings keyed by exact
header names). CSV reads the whole file and rejects input or encoded data over
2 MiB; omit `line_count`.

### shell{{if experiment}} and experiment{{end}}

Run, poll and stop data: `{id, running, exit_code, output}`, plus `truncated:true` only when output
passed 1 MiB and a `[N bytes omitted]` marker replaced its middle; a finished
command never fails for its size. `output` merges stdout and stderr.

- A nonzero exit does not fail the call or stop the program: check `exit_code`.
- A run waits up to `yield_ms` (in a program, default and maximum 30000); a
  command still running then fails the call, stopping the program before later
  steps, and keeps running: poll or stop the id in the error.
- In a program, a `yield_ms` under 100 fails before the command starts.
- A command ending in `&` returns at once with `running:false` while its job
  lives on. A later poll reads its output without waiting for it, stop ends it,
  and it is killed within 32 later commands, when its handle is evicted.
- A poll returns only new output, and `running` may be true; action `list`
  returns an array.
- To collect one to four known handles, use
  `(call "shell" {"action":"wait","ids":["sh1","sh2"]})`. Data is
  `{complete, results}` in request order. Check each row's `exit_code`,
  `output_end` and `truncated`. A timeout leaves jobs running. The rows
  share a 2 MiB encoded data limit. A later poll cannot recover clipped bytes.

### glob_files and grep_files

- `glob_files` data: `{matches: [path...], limited}`
- `grep_files` data: `{matches: [{path, line, text}...], limited}`, plus
  `skipped`, the count of files it could not search, only when any were, so
  check it before trusting a count.

Paths are relative to the search path.

### Other tools

`data` may be explicit structured data or JSON-parsed text, or null for non-JSON
text or data a program cannot represent, such as `1e999`. With null `data` a
program reads the whole text, and over 2 MiB fails the call; otherwise text over
64 KiB loses its middle, so read `data`. Parsed data may itself be an envelope;
there is no universal MCP payload path, so inspect an unfamiliar read reply
before extracting fields.

### Failures

A failed or denied call stops the program, and its error lists each nested call
that completed, exited nonzero or failed, by tool and path or id. Effects are
never rolled back, so do not blindly rerun a program with effects, or repeat a
mutation to learn its reply shape.

## try-call

`try-call` is `call` that continues past a failed local
{{if edit_file write_file}}`edit_file`, `write_file`, {{end}}`read_file`, `glob_files` or `grep_files`: it
adds `"ok"`, and a failure gives `{"ok":false,"text":error,"data":null}`.
{{if edit_file write_file}}Map it over known edits and return which failed. {{end}}Denial, cancellation and
program budgets still stop the program, failed tries count against the 32 calls,
and nothing rolls back. Other tools and runner-backed sessions reject it.

## Example

```lisp
(let reply (call "read_file" {"path":"rows.json"})
     rows (json (get reply "data" "content"))
  {"count":(len rows) "sum":(sum row rows (get row "n"))})
```

## defer and resolve

When the next step needs several independent reads, prefer one
`resolve` over serial `call`s. Build the recipes with `map`, then
filter or summarize the replies before returning them.

`defer` makes an inert recipe for `read_file`, `glob_files`, `grep_files`,
`skill` (when offered), or selected independent `ev_github` reads (not
`watch_pull_request` or `get_operation`). `resolve` preserves the requested shape,
replacing recipes with `{text,data}` replies or selected fields. Local-only batches overlap up to eight reads;
batches that include GitHub overlap up to four. Shell observations consume
output: use ordinary `call` with shell `wait` for known handles, not `defer`.

`(get recipe "data" ...)` makes an inert projection, not a read. Use it
inside another `defer` argument object to make that read depend on an earlier
recipe. Resolve only the results you want; prerequisites run automatically.
A consumer can start as soon as its own prerequisites finish, while unrelated
reads are still running. Reusing a recipe, even in a later `resolve`, runs it
only once per program. Identical calls in separate recipes are separate reads.

```lisp
(let pointer (defer "read_file" {"path":"path.txt"})
     target (defer "read_file" {"path":(get pointer "data" "content")})
     (resolve (get target "data" "content")))
```

Here `path.txt` contains exactly the target path. To compute with a reply
instead of selecting a field, resolve it first. Unresolved recipes and
projections cannot be passed to `call` or returned. A failed `resolve`
returns no partial aggregate. Deferred replies are limited to 2 MiB each
and 8 MiB combined after JSON escaping. Runner-backed sessions reject `defer`.

## Limits

64 KiB source, 16M steps, 1M values, 64 MiB data, 32 calls (recipes included),
1000 nested function calls, 8 MiB call arguments, 1 MiB result.
