# Lisp code mode

Native ev sessions, including the Codex provider, offer `codemode` alongside
ordinary tools. No feature flag, external interpreter, or Codex CLI code-mode
setting is required. Claude Code uses its own tools and does not expose this tool.

The model supplies one Lisp expression in the tool's `source` argument. ev compiles
it to bytecode, executes it with fresh local state, and returns its final value as
JSON. Tool results can be processed without sending every intermediate result to
the model. Prefer ordinary tools for simple operations or independent parallel
reads; code-mode calls are currently serial.

For example, a model can read a JSON array and return only matching identifiers:

```lisp
(let reply (call "read_file" (object "path" "issues.json"))
  (let file (get reply "data")
    (if (get file "truncated")
      (object "error" "request another file window")
      (let rows (json (get file "content"))
        (map row (filter row rows (> (get row "score") 90))
          (get row "id"))))))
```

This is a language example, not a measurement or a built-in issue API.

## Language

Literals are JSON strings, numbers, `true`, `false`, and `null`. Names are lexical
variables. Semicolon comments run to the end of the line. There is exactly one
expression per program; use `do` to sequence expressions.

| Form | Meaning |
| --- | --- |
| `(let name value body...)` | Bind one variable; evaluate the body and return its last expression. The initializer sees the outer scope. |
| `(do expression...)` | Evaluate left to right; return the last value. At least one expression is required. |
| `(if condition yes no)` | Evaluate only the selected branch. |
| `(and left right)`, `(or left right)` | Binary, short-circuit boolean operations. |
| `(map item array expression)` | Evaluate the array once, then return one result per item in order. |
| `(filter item array predicate)` | Preserve items whose predicate returns true, in order. |
| `(list value...)` | Construct an array. |
| `(object "key" value ...)` | Construct an object; keys must be strings and duplicates are errors. |
| `(get container key)` | Access an object key or zero-based array index; missing/out-of-range values are errors. |
| `(len value)` | Array/object length, or UTF-8 byte length of a string. |
| `(+ a b)`, `(- a b)`, `(* a b)`, `(/ a b)` | Binary arithmetic; division by zero and non-finite results are errors. |
| `(= a b)`, `(< a b)`, `(> a b)` | Scalar equality; numeric ordering. Collection equality is not supported. |
| `(not boolean)` | Boolean negation. |
| `(json string)` | Parse one JSON value. |
| `(call "tool_name" argument_object)` | Execute an available tool through ev's normal approval path. |

Conditions and filter predicates must be booleans; there is no implicit truthiness.
Ordinary arithmetic uses finite float64 values. Integer-valued JSON numbers beyond
±(2^53−1) retain their exact tokens for equality and forwarding to tools; arithmetic
and ordering on those preserved numbers are rejected rather than rounded. Decimal
arithmetic is floating-point, not arbitrary-precision financial arithmetic.

There are no user-defined functions, recursion, mutation, imports, ambient I/O,
quote macros, or persistent interpreter state. This is a small orchestration
language, not a Scheme or Common Lisp implementation.

## Tool results and permissions

`call` returns an object with `text`, `failed`, and `data`. A failed or denied call
stops the program immediately. It is not automatically retried. A result's `data`
is structured output when available, a parsed JSON text result otherwise, or null.

- `read_file`: `data.content` is the requested unnumbered text window, preserving
  line endings. Other fields are `path`, `start_line`, `end_line`, `total_lines`,
  and `truncated`. Default and maximum line windows still apply; check `truncated`.
- `shell`: `data` is the process observation (`id`, `running`, `exit_code`,
  `output`, and optional truncation information), not just command stdout. A
  nonzero exit code is process-result data, not a tool-operation error; inspect
  `running` and `exit_code` before continuing a dependent workflow.
- MCP: `data` is remote `structuredContent` when present. Existing MCP selection
  rules still apply; code mode does not activate a guessed or pending tool.

Structured data is limited to 1 MiB per result. Oversized data is replaced with an
explicit `error`/`truncated` object, never silently cut into invalid JSON. Native
presentation text retains its existing 64 KiB cap. A final code-mode value larger
than 64 KiB fails explicitly instead of returning truncated, invalid JSON.

Each nested call has its own unique ID. Its intent is journaled before approval
or execution; the result retains facts, attachments, and timing. `parent_call`
links audit messages to the outer `codemode` call. They appear in the transcript
but do not enter model context or consume compaction message indexes. The outer
result exposes only the final value and bounded image attachments (32 total,
8 MiB combined). Normal successful text is the JSON-encoded final value. If
attachments are omitted because of those limits or invalid sizes, a bounded
text warning is appended, so that exceptional result is no longer bare JSON.
Failures report started and successfully completed nested-call counts and the
stopped/failed tool when available, without exposing nested outputs. Earlier
effects remain; do not blindly repeat the whole program.

Permissions are checked for each nested action. A script cannot approve itself.
Steering stops further calls at the next call boundary. Cancellation propagates
to tools. Completed effects are not rolled back if a later expression fails.
Interrupted calls remain recorded as unknown outcomes; recovery and forks close
them without replaying the script. Do not blindly retry a program with effects.

## Bounds and implementation

Programs compile directly to stack bytecode. Lexical variable names resolve to
numeric slots at compile time, and expired bindings release their local roots.
Compiled programs can be reused concurrently; each run owns its stack, locals,
iteration frames, and counters. ev currently compiles each model invocation once.

Default limits are 64 KiB of source, nesting depth 128, 32 Ki instructions,
1 million execution steps, 100,000 logical values, 8 MiB of cumulative JSON bytes,
and 32 nested tool calls. Value accounting includes collection construction and
JSON traversal. These are logical work limits, not a hard heap or CPU sandbox.
Host callbacks remain responsible for cancellation and their own resource limits.
Tools have the server account's access, just as they do outside code mode.

For reproducible benchmarks and paid real-session comparisons, see
[code-mode evaluation](code-mode-evaluation.md). A fast interpreter alone does
not establish faster or cheaper agent work.
