# Code-mode programs

The `codemode` tool runs one program in a small Lisp. The
[ev-lisp](../crates/ev-lisp/src/lib.rs) crate owns that language: the
compiler, the virtual machine, recordings and the debugger. It depends on no
other ev crate. A session and the `ev lisp` command run the same compiler and
machine, so a program behaves the same in both when its tools answer the same.

Use `ev lisp` to try a program before a model depends on it, to see why one
failed, and to pin a program's behavior in a test. The
[tool description](../crates/ev-tools/prompts/codemode-tool.md) is the reference
for the language's forms and limits; [Session tools](tools.md#code-mode)
covers the tool in a session.

## Run a program

```sh
ev lisp run -f totals.lisp
ev lisp run -e '(sum n [1 2 3] (* n n))'
cat totals.lisp | ev lisp run -f -
```

`ev lisp run` compiles the program, runs it, and prints the result as one
line of JSON. It starts no server and needs none.

The program's calls reach this machine's tools in the current directory, or
in the `--cwd` directory. The effects are real: `write_file` writes and
`shell` runs the command. The command differs from a session in these ways:

- It offers `read_file`, `glob_files`, `grep_files`, `write_file`,
  `edit_file`, `shell` and `experiment`. It offers no MCP, browser, desktop
  or session tool.
- It writes no journal, and it does not verify a workspace.
- It runs a deferred batch one read at a time. A session overlaps up to four.
  The replies are the same.

The rules for a nested call are the session's: the same tools are forbidden,
`try-call` accepts only tools whose failure is definite, and a deferred batch
must be valid as a whole before any read runs.

A failure prints `ev: line L, column C: MESSAGE` to standard error and exits
with status 1. A wrong argument to the command exits with status 2. The
command reads at most 64 KiB of program, the language's source limit.

`ev lisp check` compiles a program without running it. It prints `ok`, or
the first error:

```console
$ ev lisp check -e '(len 1 2)'
ev: line 1, column 1: (len value); got 2 arguments
```

## Functions

A program is zero or more function definitions followed by one expression.

```text
(defn size (node)
  (if (has node "children")
      (sum child (get node "children") (size child))
      (get node "bytes")))
(size (json (get (call "read_file" {"path": "tree.json"}) "data" "content")))
```

A function has a name, parameters and one body. It sees its parameters and
no variable of its caller. It can call itself and any other function in the
program, whatever their order. A function is not a value: a program cannot
pass one, return one, or define one inside an expression.

Calls nest at most 1000 deep. A recursion that passes the limit fails with
`calls nest too deep` and names the function. Each call also spends steps,
so the step limit bounds a recursion that stays shallow but never ends.

## Record and replay

A program's only outside inputs are its tools' replies. A run that receives
the same replies repeats the first run exactly, without its effects.

```sh
ev lisp run -f totals.lisp --record totals.jsonl
ev lisp run -f totals.lisp --replay totals.jsonl
```

`--record` writes what each tool answered. `--replay` answers from that file
and calls no tool, so the second command gives the same result on a machine
that has none of the files.

A recording is JSON Lines. The first line is `{"recording":1}`. Each later
line holds one request and its outcome, in the order the program made them:

| Request | Outcome |
| --- | --- |
| `call`: a tool's `name` and its `arguments` text | `reply`, or the `error` that stopped the program |
| `try_call`: the same fields | `reply`, a `failed` try the program continued past, or `error` |
| `resolve`: the deferred reads of one batch | `replies`, or `error` |
| `defer`: the name of a call the program asked to defer | `allowed`, which is `true` or `false`, or `error` |

A `defer` reaches no tool until its `resolve`, but the host decides whether
the call may be deferred, and that answer is recorded each time. A replay
gives the same answers, so a `defer` the host refused stops the replayed
program where it stopped the recorded one.

This excerpt of a recording shows the first line and one call. The reply's
`text` and `data` are cut short here.

```text
{"recording":1}
{"call":{"name":"read_file","arguments":"{\"path\":\"ledger.json\"}"},"reply":{"text":"...","data":{"value":{"content":"...","total_lines":145}}}}
```

The file is created before the program runs, and each line is written when
its call finishes, so a run that dies leaves what it read. `--record` refuses
the file the program was read from, under any name or through standard
input, since creating the recording would empty it. `ev lisp debug` does not
start a session when a write to the recording fails. A recording holds the
tools' full replies, which include file contents and absolute paths. Treat
one like the data it was made from. Regular recordings use mode `0600`,
including when `--record` replaces an existing output.

During a live `run` or `debug`, Ctrl-C and SIGTERM stop the program's shell
process groups before `ev` exits, even if another signal arrives during
cleanup. A child that moves to its own session is outside those groups and
can keep running.

A file is read as a recording only when every line is well formed: a first
line that holds the version alone, then one request per line with an outcome
that request can have, and no unknown field.

A reply is recorded only when it reads back from the file as it is. Two
kinds do not. `serde_json` keeps the object keys
`$serde_json::private::Number` and `$serde_json::private::RawValue` for
itself, and reads an object that starts with one of them back from text as
another value. It also reads data nested less deep than a program may hold
it: a line is read at most 127 levels deep, a few of which are the line's
own, so a call's reply records when its data nests at most 124 deep. A
recorded run that receives either stops with `the reply cannot be recorded`.
Run that program without `--record`.

Replay applies the same rule to a file it did not write: it refuses a
recording in which an object starts with one of those keys, and names the
line.

A recording answers only the program it was made from. Replay stops when the
program asks for something the recording does not hold next:

```console
$ ev lisp run -e '(call "read_file" {"path": "other.json"})' --replay tree.jsonl
ev: line 1, column 1: the recording diverges at event 1: the program made call read_file {"path":"other.json"}, but the recording has call read_file {"path":"tree.json"}; record it again
```

A divergence stops the program even inside `try-call`. A program that ends
without making every recorded call also fails, and a program that fails on
its own says how many recorded calls it left. You can change a program and
keep its recording as long as its calls stay the same.

## Debug a program

```sh
ev lisp debug -f totals.lisp
ev lisp debug -f totals.lisp --replay totals.jsonl
```

`ev lisp debug` steps through a program forward and backward. Its commands
follow gdb's names. It reads them from each `-ex COMMAND` argument in order,
then from standard input, and it shows a `(ev-lisp)` prompt on a terminal.

The debugger always runs against a recording. Without `--replay`, it first
runs the program once against the tools, with their real effects, and keeps
the replies in memory; `--record` also saves them. Every step after that
reads the recording. Going backward therefore never repeats a write or a
shell command. If the replay does not end as that first run did, the
debugger says so before the first prompt.

The command exits with status 0 when the session ends, whether the program
finished or failed. It exits with status 1 when the program does not compile
or the recording cannot be read.

A position is a tick: the number of machine operations run so far. The
debugger goes backward by running the program again from tick 0 to the
earlier tick, and it does the same to show the state before a form that
failed. A program is bounded at 16 million steps, so this needs no snapshot.

This session debugs a program that fails on a missing key. It runs to the
failure, reads the row that failed, and then goes back to before the loop.

```console
$ ev lisp debug -f sum.lisp --replay sum.jsonl
(ev-lisp) continue
tick 15: the program failed: line 3, column 20: get path segment 1 ("amount"): missing key "amount"; keys are "cents", "id", "region", "status"
line 3, column 20, in sum row
3	     (sum row rows (get row "amount")))
	                   ^^^^^^^^^^^^^^^^^^
(ev-lisp) print (keys row)
["cents","id","region","status"]
(ev-lisp) backtrace
#0  sum row, item 1 of 24, line 3
#1  the program
(ev-lisp) reverse-finish
tick 11, line 3, column 6
3	     (sum row rows (get row "amount")))
	     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^
(ev-lisp) print (len rows)
24
```

| Command | Effect |
| --- | --- |
| `run` | Start again and continue |
| `start` | Start again and stop at the first form |
| `continue`, `c` | Run to a breakpoint, a watched write, or the end |
| `step`, `s` | Run to the next form, entering loops and calls |
| `next`, `n` | Run to the next form at this depth, over loops and calls |
| `finish`, `fin` | Run until the innermost loop or call ends |
| `stepi`, `si` | Run one operation |
| `reverse-step`, `rs` | Go back to the form before this one |
| `reverse-next`, `rn` | Go back to the form before this one at this depth |
| `reverse-continue`, `rc` | Go back to the last breakpoint or watched write |
| `reverse-finish` | Go back to where the innermost loop or call began |
| `reverse-stepi`, `rsi` | Go back one operation |
| `tick [N]` | Show the position, or go to tick `N` |
| `break LINE[:COLUMN]`, `break FUNCTION`, `b` | Stop before a form |
| `watch NAME` | Stop after `NAME` is bound or rebound |
| `delete [N]`, `d` | Remove breakpoint or watch `N`, or all of them |
| `print EXPRESSION`, `p` | Evaluate an expression with the variables in scope |
| `info locals`, `info breakpoints`, `info budget` | Show variables, stops, or what the limits have left |
| `backtrace`, `bt` | Show the open loops and calls, innermost first |
| `list [LINE]`, `l` | Show the source around the position or `LINE` |
| `quit`, `q` | Leave |

An empty line repeats the last command. `help` prints this list.

`print` accepts any expression of the language and can call the program's
functions. It does not call tools: `call`, `try-call` and `defer` are
refused, which leaves `resolve` no read to run. It works on copies of the
variables, so it cannot change the run. A loop counts as a frame:
`backtrace` shows which item a `map`, `filter`, `reduce`, `sum`, `sort-by`
or `group-by` is at, and `finish` leaves it.

`stepi` can stop between operations while a variable is mid-update. An
`assoc` or function call that immediately overwrites a variable can release
its old value before the store. An `assoc` whose result is returned directly
can also release the function's locals, including parameters. This lets
`assoc` update an object in place if nothing else holds it. At these stops,
`info locals` shows `<released>` for a released variable and `print` reports
an error if it reads one.

## Program corpus and benchmark

The [program corpus](../crates/ev-lisp/corpus/README.md) holds programs of
the kind a model writes, each with a recording and its expected result or
failure. One test runs each program plainly, in the debugger at full speed,
and in the debugger one form at a time, and requires the same end from all
three. Add a case there when a change to the language must keep a whole
program working, or must keep a common mistake's error message.

The benchmark times compilation and execution of fixed workloads. Compare a
change with its base on the same machine, in release mode:

```sh
cargo run --release -p ev-lisp --example bench
```
