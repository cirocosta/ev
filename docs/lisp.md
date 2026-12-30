# ev Lisp

Use `ev lisp` to run a small program locally. A program can read many
files and return a single JSON value. It needs no model, session or
daemon. A live program has your shell's access to files and commands.
There is no confirmation step or rollback.

```sh
ev lisp run --help
ev lisp run -e '(map x [1 2 3] (* x x))'
```

The second command prints `[1,4,9]`. `map` binds each item to `x` and
evaluates the last expression for that item.

## Bind and reuse values

A program has one final expression. Put any function definitions first.
A `let` takes alternating names and values, then a body. Bindings are
visible to later values in the same `let`. Functions see their
parameters and can call other named functions.

```sh
ev lisp run -f - <<'LISP'
(defn square (x) (* x x))
(let numbers [1 2 3 4]
     large (filter n numbers (> n 2))
     {"values": large "sum": (sum n large (square n))})
LISP
```

The result is `{"sum":25,"values":[3,4]}`. Functions occupy the first
position of a call. To map `square`, write `(map x numbers (square x))`.
If you try `(map (fn (x) (* x x)) [1 2 3])`, the compiler points at
`fn` and suggests the first example.

### Work with JSON

Strings, numbers, booleans and `null` use JSON spelling. Array and
object members can be expressions. Commas and colons are optional.
A semicolon starts a comment to the end of the line.

```sh
ev lisp run -f - <<'LISP'
(let rows [{"name":"a" "ms":35} {"name":"b" "ms":12} {"name":"c"}]
     timed (filter r rows (has r "ms"))
     slowest (sort-by r timed (- (get r "ms")))
     (map r slowest (get r "name")))
LISP
```

This prints `["a","b"]`. Sorting is stable. Choose all numeric or all
string keys. Negate a number to sort in descending order.

| Expression | Result |
| --- | --- |
| `(get {"a":[4 5]} "a" 1)` | `5`. Indices start at zero. A missing part of a path fails. |
| `(get-or {} "a" 3)` | `3`. Takes one key or index. A present `null` stays `null`. |
| `(assoc {"a":1} "b" 2)` | A new object with both keys. |
| `(type [])` | `"array"`. Use `type` before inspecting unfamiliar data. |
| `(len "café")` | `5`. String lengths and slices count UTF-8 bytes. |
| `(num "05.50")` | `5.5`. Supply a second argument for a fallback. |
| `(concat "page " (str 2) " of 10")` | `"page 2 of 10"`. Convert one value with `str`, then combine strings with `concat`. |
| `(join ["ev" "dictate"] " ")` | `"ev dictate"`. The array comes first, then the separator. |
| `(reduce total 0 x [1 2 3] (+ total x))` | `6`. Each result becomes the next value of `total`. |
| `(group-by x ["aa" "b"] (str (len x)))` | `{"1":["b"],"2":["aa"]}`. Group keys are strings. |

Conditions take booleans. `=` compares scalars. Use `(type x)` to check
for an array or object before comparing its members. Use `do` to
sequence effects and return the last result.

## Inspect a tool before calling it

List the tools, then print a tool's input schema. The last command
uses `jq` to show just the argument names.

```sh
ev lisp tools
ev lisp tools grep_files
ev lisp tools read_file | jq '.properties | keys'
```

Use `-e` for one expression, `-f NAME` for a file and `-f -` for stdin.
`--cwd DIR` selects the tools' directory. It does not change how the
CLI finds the program or recording.

Run this at the repository root. It reads the protocol version from
the source without printing the rest of the file.

```sh
ev lisp run -f - <<'LISP'
(let reply (call "grep_files" {"path":"crates/ev-protocol/src"
                              "query":"^pub const API:"})
     data (get reply "data")
     {"versions":(map m (get data "matches") (get m "text"))
      "limited":(get data "limited")
      "skipped":(get-or data "skipped" 0)})
LISP
```

`call` runs immediately. It returns `text` for display and `data` for
the program. Read structured fields before parsing display text.

| Tool | Important fields under `data` |
| --- | --- |
| `glob_files` | `matches` holds paths. Check `limited`. |
| `grep_files` | Each match has `path`, `line` and `text`. Check `limited` and optional `skipped`. |
| `read_file` | `content` holds the exact window. Inspect `start_line`, `end_line`, `total_lines` and `truncated`. |
| `shell` | Check `exit_code`. `output` combines stdout and stderr. |

A plain Lisp read defaults to the whole file. Use `start_line` and
`line_count` for a window. A window over 2 MiB or a file over 16 MiB
fails. The 2,000-line cap on direct model reads does not apply here.
With `format: "csv_header"`, omit `line_count` and read `data.rows`.
Each row has a `value` object keyed by header names.

## Record and debug a group of reads

Use a private scratch directory. A recording contains the tools'
arguments and replies, which can include paths and file contents.
`--record` can replace an existing output file.

```sh
work=$(mktemp -d /tmp/ev-lisp.XXXXXX) || exit 1
cat > "$work/manifests.lisp" <<'LISP'
(defn mentions (reply term)
  (contains (get reply "data" "content") term))

(let found (get (call "glob_files" {"pattern":"crates/*/Cargo.toml"
                                    "limit":30}) "data")
     files (get found "matches")
     reads (resolve (map p files (defer "read_file" {"path":p})))
     users (filter r reads (mentions r "ev-lisp"))
     {"limited": (get found "limited")
      "crates": (map r users (get r "data" "path"))})
LISP

ev lisp check -f "$work/manifests.lisp"
ev lisp run -f "$work/manifests.lisp" --record "$work/reads.jsonl"
ev lisp run -f "$work/manifests.lisp" --replay "$work/reads.jsonl"
```

`check` compiles without running. The live run finds manifests and
reports which mention `ev-lisp`. It caps the glob at 30 files to stay
within 32 calls. If `limited` is true, narrow the search before drawing
a conclusion.

`defer` describes a read. `resolve` executes the reads and replaces each
description with its result in the same position. Local runs execute
them in order. A session can overlap independent reads. Never return an
unresolved description or pass one as a tool argument.

Reuse the recording to step through the program without reading the
workspace again.

```sh
ev lisp debug -f "$work/manifests.lisp" --replay "$work/reads.jsonl" \
    -ex 'break mentions' -ex run -ex 'print term' -ex bt \
    -ex reverse-step -ex quit
```

Without `--replay`, **debug runs the program once** to collect replies
before it lets you step. Stepping backward does not repeat or reverse
a tool's effects. A replay checks the calls it consumes. If the program
asks for different calls, make a new recording after reviewing them.

Run `help` at the debugger prompt. Use `next` to step over a call,
`step` to enter it, `watch NAME` to stop on a binding and `info budget`
to see remaining resources. `print` evaluates in the current scope
without running tools.

### Inspect a released local

`stepi` stops after one instruction. If a call or `assoc` overwrites a
variable, the VM can release the old value before storing the new one.
A function that returns `assoc` directly can also release its locals.
This lets `assoc` update an object in place when no other reference
remains.

```sh
ev lisp debug -e '(defn add (o k) (assoc o k 1)) (add {} "x")' \
    -ex 'break add' -ex run -ex stepi -ex 'info locals' \
    -ex 'print o' -ex reverse-stepi -ex 'print o' -ex quit
```

After `assoc`, `info locals` lists `o` and `k` as `<released>`. The first
`print o` reports `variable was released before this stop`. Use
`reverse-stepi` to inspect the value before the instruction. The second
`print o` shows `{}`.

## Overlap reads in a session

Use `defer` and `resolve` for file, search, and cataloged
`skill` reads in the server's `codemode` tool. A plain `map` over
`read_file` runs one call at a time. Batch the recipes and reduce the
replies in the same program. Local-only batches can run up to eight
reads at once. Batches that include GitHub can run up to four. Keep each reply
within 2 MiB after JSON escaping and the combined replies within
8 MiB. A failed `resolve` returns no partial result.

Use `(get recipe "data" ...)` in another recipe's arguments to select a
field from an earlier read without running it yet. A projection cannot grant
new permissions. The server checks the filled-in arguments just as it
checks an ordinary deferred read. Use `resolve` to inspect a whole reply.
Passing a bare recipe to `defer` fails before the read starts.

Resolve only the results you need. The server finds their prerequisites and starts each
consumer as soon as its own inputs are ready, without waiting for unrelated
reads. The result preserves the requested shape and omits prerequisites
unless you request them too. A recipe runs at most once per program,
including across `resolve` calls. Separate recipes have separate replies.
A graph checks demanded argument projections as each source reply arrives,
without waiting for the consumer's other inputs. It checks cached source
replies before starting any reads in the graph.

```lisp
(let pointer (defer "read_file" {"path":"path.txt"})
     target (defer "read_file" {"path":(get pointer "data" "content")})
     (resolve (get target "data" "content")))
```

In this example, `path.txt` contains the target path with no trailing
newline. After a native editor save, a graph read counts as reading the
whole file only if the read is complete and the resolved output gives the
program its exact content (for example, `data.content` above). Metadata-only
projections and hidden prerequisites leave the write guard in place.
Resolving the cached content later counts only if the save is still current.

A recipe can take projections from more than one prerequisite.
For example, use the path and line number from a search match to read
just that line:

```lisp
(let matches (defer "grep_files" {"path":"." "include":"status.txt" "query":"rollover"})
     line (defer "read_file" {"path":(get matches "data" "matches" 0 "path")
                              "start_line":(get matches "data" "matches" 0 "line")
                              "line_count":1})
     (resolve (get line "data" "content")))
```

`grep_files` returns match paths relative to its search root. Searching
from `.` lets you pass the match path directly to `read_file`. If you
search from a subdirectory such as `notes/`, prefix the match path with
`notes/` before passing it to `read_file`. A search of a single file
returns `.` as the match path, not the file name.

A projection only selects a field. To parse a JSON manifest and create
one recipe per entry, first resolve the manifest, then parse it and make
those recipes in a separate stage. A failed graph returns no partial
result, even if an independent read succeeded. For a read that may be
missing and should not fail the whole program, use a separate `try-call`.

`ev lisp` can select projections from replies already resolved in the
program, but cannot schedule dependency graphs. Runner-backed sessions
do not support `defer`.

For a [built-in GitHub read](tools.md#built-in-github-tools), the
server can overlap calls in a plain `map`. Have the model select
`get_issue`, then run the program on the next model request.
Substitute your repository and issue numbers to get a list of titles.

```lisp
(let repo "owner/repo"
     (map n [7 12]
       (get (call "mcp__ev_github__get_issue" {"repository":repo "number":n})
            "data" "item" "title")))
```

Use one unconditional `call` per item. Write the tool name as a string
literal. Build arguments from the item and bindings outside the loop.
Keep `try-call` out of the body and `defer` and `resolve` out of the
program. Results stay in input order, but later calls can start
before an earlier one fails.

`ev lisp run` has no GitHub tools and runs local reads in order.

## Handle failures

A failed `call` stops the program. For a missing optional file use
`try-call` and check `ok`.

```sh
ev lisp run -f - <<'LISP'
(let r (try-call "read_file" {"path":"local.json"})
     (if (get r "ok") (json (get r "data" "content")) {}))
LISP
```

`try-call` handles failures of local `read_file`, `glob_files`,
`grep_files`, `write_file` and `edit_file`. A denial or budget error
can still end the program. Earlier writes remain.

A shell command can exit nonzero without failing the tool call.

```sh
ev lisp run -e '(get (call "shell" {"command":"exit 7"}) "data" "exit_code")'
```

The program prints `7`. A command that outlives the wait fails the
step. For a new command, `yield_ms` must be at least 100. The default
and maximum wait in a program are 30 seconds. Check effects before
rerunning any program that started work.

## Limits and source

One program has a 64 KiB source limit, 16 million steps, 1 million
values, 64 MiB of data, 32 tool calls, 8 MiB of encoded call arguments,
1,000 nested function calls and a 1 MiB result. A deferred read counts
its filled-in arguments once, when requested. Reduce large results
inside the program. Split the work when it cannot fit.

See the [language implementation](../crates/ev-lisp/src/compile.rs),
[limits](../crates/ev-lisp/src/lib.rs), [example programs and
recordings](../crates/ev-lisp/corpus) and [session tools](tools.md).
