# Code mode

Native sessions offer a `codemode` tool next to the ordinary tools. The model
sends one small Lisp expression. ev compiles it, runs it on the turn's thread,
and returns only its final value. A program can call other tools serially and
filter, join, or count their data locally, so intermediate results do not pass
through the model. Claude Code sessions use their own tools and do not offer
`codemode`. Asides have no tools.

Prefer ordinary tools for one simple call or for independent reads that can run
in parallel; nested calls are serial. The native system prompt tells models to
prefer a program when large output reduces to a small answer or calls depend on
each other. In `ask` mode, a program's read-only calls need no approval, while
each shell command does.

The terminal shows a program's source after `λ` and indents its nested calls.
The viewer shows the source and returned value, and `ev view dump` indents nested
calls under their program.

For example, this program sums paid rows of a JSON file:

```lisp
(let rows (json (get (call "read_file" (object "path" "ledger.json"))
                     "data" "content"))
     paid (filter r rows (= (get r "status") "paid"))
  (round (sum row paid (get row "amount")) 2))
```

## Language

Literals are JSON values. `{"key": expr, ...}` and `[expr ...]` build objects
and arrays whose values may be any expressions, so `{"path": f}` works; commas
and colons are optional, so `{"path" f}` reads the same. Bare names are lexical variables. A semicolon starts a comment. A program is one expression;
use `do` to sequence several.

| Form | Meaning |
| --- | --- |
| `(let a value b value ... body)` | Bind names in order, each value seeing the earlier ones; return the body. |
| `(do expr...)` | Evaluate left to right; return the last value. |
| `(if condition then else)` | Evaluate only the selected branch. |
| `(and a b)`, `(or a b)` | Short-circuit boolean operations. |
| `(map item array expr)` | One result per item, in order. |
| `(filter item array predicate)` | Keep items whose predicate is `true`, in order. |
| `(reduce acc initial item array expr)` | Fold `array`; `expr` sees `acc` and `item` and returns the next `acc`. |
| `(sum item array expr)` | Add the numbers `expr` gives for each item. |
| `(sort-by item array key)` | Stable sort by keys that are all numbers or all strings. |
| `(group-by item array key)` | An object from each string key to its items, in order. |

| Builtin | Meaning |
| --- | --- |
| `(list v...)`, `(object "key" v ...)` | Build an array or object. Object keys are strings; duplicates are errors. |
| `(get container key...)` | Follow object keys and zero-based array indexes. A missing key is an error that names the keys present. |
| `(get-or container key default)` | `get` of one key or index, or `default` when it is missing. |
| `(has container key)` | Whether a key or index exists. |
| `(assoc object "key" v)` | A new object with the key set; the original is unchanged. |
| `(len v)`, `(keys object)` | Array or object length, or a string's UTF-8 byte length; an object's sorted keys. |
| `(+ a b...)`, `(* a b...)`, `(- a b)`, `(- a)`, `(/ a b)` | Finite float arithmetic. Division by zero is an error. |
| `(round n)`, `(round n decimals)` | Round half away from zero, to an integer or 0 to 15 decimals. |
| `(= a b)`, `(< a b)`, `(> a b)`, `(<= a b)`, `(>= a b)` | Scalar equality; ordering of two numbers or two strings. |
| `(not b)` | Boolean negation. |
| `(json string)`, `(str v)` | Parse one JSON value; encode a value as JSON text (strings stay as they are). |
| `(concat v...)`, `(split string separator)` | Join strings or arrays; split a string. |
| `(contains haystack needle)` | Substring test, or scalar membership in an array. |
| `(slice v start [end])` | Subarray by index, or substring by byte offsets; `end` defaults to the end and is clamped. |
| `(reverse array)` | The items in reverse order. |
| `(call "tool" arguments)` | Run an offered tool through ev's normal approval path. |

Conditions and predicates must be booleans; there is no implicit truthiness.
Integer JSON numbers beyond ±(2^53-1) keep their exact tokens for equality and
for forwarding to tools; arithmetic and ordering on them are errors rather than
rounded. Collection equality is not supported. There are no user-defined
functions, recursion, mutation, imports, or ambient I/O.

String literals may contain raw line breaks and tabs, so programs can embed
scripts. Errors name the line and column of the failing form. The end of the source
closes any forms still open, because models often drop final parentheses, and a
`]` or `}` closes the forms left open inside its bracket; neither reorders
anything. Surplus closers after the last form are ignored. A misplaced `)` before
other forms is still an error; when one moved forms into a fixed-arity form, the
error names that form and the forms that moved. `(+ x)` and `(* x)` are `x`.

## Tool calls

`call` returns `{"text": ..., "data": ...}`. `text` is the tool's ordinary
result text. `data` is:

- `read_file`: `{path, content, start_line, end_line, total_lines, truncated}`.
  `content` is the exact unnumbered window with its original line endings. In a
  program, `read_file` reads to the end of the file by default and past the
  2000-line page, up to the data limit; `start_line` and `line_count` select a
  window. The journaled text keeps at most 2000 numbered lines and notes the
  range the program read.
- `shell` and `experiment`: the process observation (`id`, `running`,
  `exit_code`, `output`, and truncation fields), whole even when the journaled
  text is cut at 64 KiB. A nonzero exit code is data, not a tool failure.
- `glob_files`: `{matches, limited}` with matching paths; `grep_files`:
  `{matches, limited}` with `{path, line, text}` objects. Paths are relative to
  the search `path`, as in the text; join them with it for `read_file`.
- Other tools: the text parsed as JSON when it is JSON, otherwise `null`. MCP
  results include `structuredContent` in their text.

Structured data over 2 MiB becomes `{"error": ..., "truncated": true}`; it is
never cut into invalid JSON.

A program can call only tools offered in the same model request. It cannot call
`codemode`, `plan`, `ask`, `subagent`, `memory`, `report_bug`, or the `session_*`
coordination tools. A failed or
denied call stops the program. The outer result then reports how many nested
calls started and completed and which tool stopped, but never the outputs of
successful nested calls. Effects are not rolled back; do not rerun a program with
effects blindly.

Each nested call goes through the effect check and approval of an ordinary call.
A program cannot approve its own effects. Steering input stops the program at the
next call. Cancellation reaches the running tool, and the program stops at the
next call or within 1024 loop steps. Nested attachments return with the outer result, at most
32 and 8 MiB in total; omitted ones are reported in the text.

## Journal

A nested call is journaled as `codemode.call` before its approval or execution,
and its result as `codemode.result` before the program continues. Both name the
outer call in `parent`. These events are not messages: they never enter model
context, compaction indexes, companion batches, or other readers of conversation
messages, and servers without code mode ignore them. The transcript shows nested
calls after their parent, with `Transcript::parent` naming the program call of a tool item.

The authority admits a nested call only under an open `codemode` call of the
current turn, one at a time, with a call id unique in the turn. The outer result
and the turn end wait until the nested call has a result. Turn end, restart
recovery, and fork record an unknown outcome for an open nested call, then for its
program. They never replay a program.

## Limits and implementation

Default limits are 64 KiB of source, nesting depth 128, 32 Ki instructions,
1 million steps, 100,000 values, 8 MiB of data bytes, 32 tool calls, and a 64 KiB
final value. Values count collection elements, parsed JSON nodes, and strings a
program builds; data bytes count parsed JSON, call arguments, tool results, and
built strings. Loops charge their steps at each pass, and an operation that scans
or builds data charges one step per 16 bytes or items. Encoding for a result,
`str`, or call arguments stops at its limit, because shared values can encode far
larger than their memory. Collections nest at most 128 levels. These are logical work limits, not a heap or CPU sandbox; tools
keep the server account's access.

Programs compile to immutable stack bytecode with names resolved to slots. Each
run owns its stack, locals, and iteration frames, so a compiled program is
reusable. Values are reference counted within the run. Tool data is parsed
directly into run values, sharing repeated keys and short strings and reusing
the sorted order of repeated object shapes.

[Code mode evaluation](code-mode-evaluation.md) records interpreter benchmarks,
the cost to sessions that do not use code mode, and paid comparisons with real
models.

The interpreter source is in
[crates/ev-tools/src/codemode](../crates/ev-tools/src/codemode), and the session
host is in [runtime/codemode.rs](../crates/ev-session/src/runtime/codemode.rs).
