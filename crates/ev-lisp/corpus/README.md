# Program corpus

Each case is a program of the kind a model writes for the `codemode` tool,
with what its tools answered and how it must end:

- `NAME.lisp`: the program.
- `NAME.jsonl`: what the tools answered, as `ev lisp run --record` wrote it.
  A program that calls no tool has none.
- `NAME.expect`: the program's result, or `error: ` and its failure.

The test `every_corpus_program_ends_as_expected_however_it_is_run` runs each
program on its recording three ways: plainly, in the debugger at full speed,
and in the debugger one form at a time. All three must end as `NAME.expect`
says, and the program must make every recorded call. No tool runs.

The cases are hand-written from the idioms that the tool's description and
the session prompt teach, and from the mistakes those texts warn against
(`mistake-*`). They are not captured from sessions.

## Adding or changing a case

A recording holds the absolute path of the directory it was made in, so make
it in a neutral copy of `files/`, the inputs the recordings were made from:

```sh
corpus=$PWD/crates/ev-lisp/corpus
rm -rf /tmp/ev-lisp-corpus && cp -R "$corpus/files" /tmp/ev-lisp-corpus
cd /tmp/ev-lisp-corpus
ev lisp run -f "$corpus/NAME.lisp" --record "$corpus/NAME.jsonl"
```

Delete a recording that holds only its first line. Then write the
expectations and read the diff before you keep it:

```sh
EV_LISP_BLESS=1 cargo test -p ev-lisp corpus
```

A change to the language that changes a program's result or its failure text
shows as a diff in `NAME.expect`. A change that makes a program ask its tools
something else fails with `left recorded calls unmade`; record the case
again.
