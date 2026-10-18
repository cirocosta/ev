---
status: draft
created: 2026-10-19
---

# Annotations: marks in the model's answers

## Summary

The model may mark a few words of its final answer with a Markdown link
whose target starts with `ev:`. A mark says one of four things: this claim
rests on a tool result of this session (`ref`), these words may be wrong
and here is the alternative and why (`unsure`), the answer depends on an
assumption the reader should confirm (`assume`), or the reader must choose
(`decide`). Plain relative links to files (`[parse.go:12](parse.go#L12)`)
open the file or its diff. The server validates marks when it records the
assistant message and stores them on the message, as tool results store
facts. ev-view draws them as hatched underlines with hover cards; the
terminal draws them as short ASCII tags with a footer. Acting on a mark
sends structured input back to the model.

Real token probabilities are not available from the provider (see
[Logprobs](#6-logprobs)). All marks are model-authored and qualitative.
ev never shows a probability or a confidence number.

A small eval (19 turns) found no broken syntax (0 broken marks, 0 marks
in code, 0 false marks, every `ref` resolved), though it rests on only 4
`ev:` links and 13 file links. It also shows that the first
draft of the instructions is too timid: the models wrote 4 `ref` marks and
no `unsure`, `assume`, or `decide` mark in 16 answers, and hedged in prose
instead. The next step is a second draft of the instructions and the same
eval, before any code.

## 1. Goals and non-goals

### Goals

- Show the reader, in place, which parts of an answer to trust, to check,
  or to act on, without making the answer longer.
- Link claims to the evidence in this session: the shell run, the test
  result, the file and line.
- Turn a mark into an action: accept an alternative, confirm or correct
  an assumption, answer a decision point. Each action becomes input that
  the model reads.
- Degrade to readable Markdown everywhere ev does not draw marks:
  GitHub, copy and paste, other viewers, and older ev clients.
- Never move finished text while the answer streams.

### Non-goals

- Calibrated confidence. Model self-reports are not calibrated, and the
  provider gives no token probabilities. No numbers.
- Marks in code, commands, headings, or tool arguments.
- Style or emphasis marks. Markdown already has bold and italic.
- Replacing `ask`. `ask` stops the turn before the model acts; `decide`
  lists a choice that remains at the end of an answer.
- Marks in subagent answers. Their reader is the parent model.

### Candidates ranked

Value is what the reader gains. Reliability is how well a model produces
the mark today, from the eval below and from what the model can see.

| Candidate | Value | Reliability | Notes |
|---|---|---|---|
| File and line references that open the file or the diff | high | high | 9 of 16 eval answers already linked files with `path#L12`; plain Markdown, no new syntax |
| Claims linked to the tool result that backs them | high | medium | works only with ids the model can see: shell ids (`sh1`) yes, call ids no (probe p13) |
| Decision points the reader must answer | high | medium | overlaps `ask`; the model chose `ask` in p07, which is correct before acting |
| Assumptions the reader should confirm | high | low | models state them in prose ("isn't specified in this repository"); not marked in the eval |
| Uncertain words with an alternative and a reason | medium | low | the look that differentiates ev, but 0 uses in the eval; content is model-authored and uncalibrated |
| Footnoted caveats | low | high | prose already carries caveats; no action follows from them. Dropped. |

The order of the rollout follows this table: references and evidence
first, the uncertainty marks after the instructions pass the eval.

## 2. Annotation kinds

A closed set of four kinds. Any other `ev:` target is invalid and renders
as its link text.

| Kind | Form | Means | Reader action |
|---|---|---|---|
| `ref` | `[claim](ev:ref/sh3)` | the claim rests on that tool result of this session | open the call; hover shows its output |
| `unsure` | `[42.6 kg](ev:unsure "41.8 kg \| 44.0 kg -- read from a stale fixture")` | these words may be wrong; alternatives replace them; the reason says why | accept an alternative, or dismiss |
| `assume` | `[one region](ev:assume "the service runs in one region")` | the answer depends on this; the model did not check it | confirm, or correct in own words |
| `decide` | `[the backoff](ev:decide "exponential \| linear")` | work cannot go on until the reader chooses | choose an option, or answer in own words |

File references are not a kind. They are ordinary relative links,
`[parse.go:12](parse.go#L12)` or `#L10-L20`, that ev-view resolves against
the session directory.

### Rules

- Budget: at most 3 `unsure`, `assume`, and `decide` marks per answer, and
  at most 5 `ref` marks. The server marks the excess invalid, in order.
- A mark covers 1 to 8 words. Never a whole sentence.
- Never inside code spans, code blocks, headings, or other links.
  CommonMark already treats a link inside a code span as text, so the
  parser cannot see it.
- Never for style, wording, or emphasis.
- `unsure` needs a reason. Alternatives are optional, but each must be a
  drop-in replacement for the marked words, so that accepting it reads
  correctly.
- `unsure` only for facts the reader may act on, and only when a quick
  tool call cannot settle them. Prefer the tool call.
- No probabilities or confidence words in titles ("70%", "likely" as a
  score). The hatch shows the kind, not a degree.
- A verified, confident answer has only `ref` marks, or none.

## 3. Syntax

### Candidates

1. GFM footnote with a kind prefix: `42.6 kg[^?1]` and later
   `[^?1]: 41.8 kg -- stale fixture`.
2. Inline HTML-like tag:
   `<ev-unsure alt="41.8 kg" why="stale">42.6 kg</ev-unsure>`.
3. Link with an `ev:` target and a title:
   `[42.6 kg](ev:unsure "41.8 kg -- stale fixture")`.
4. Custom brackets: `{?42.6 kg|41.8 kg|stale fixture?}`.

### Comparison

The terminal column is what ev's glamour renderer prints today (checked
with `internal/term.Markdown` on all four forms).

| Criterion | Footnote | HTML tag | `ev:` link | Brackets |
|---|---|---|---|---|
| Marks a span | no: a point after the words | yes | yes | yes |
| Terminal today | raw `[^?1]` and raw definition | tag stripped, words kept | words, then `ev:unsure` as an OSC 8 link; title lost | raw |
| GitHub | renders a footnote (a `?` label is untested) | unknown tag stripped, words kept | link without a usable target (unknown scheme); words kept | raw |
| Raw copy and paste | readable | noisy | readable | noisy |
| ev-view today | raw text (footnotes off) | tag shown as text | styled as a link | raw |
| Streaming | span unknown; content arrives with the definitions at the end | pulldown-cmark emits open and close tags as separate events; the viewer pairs them | decided when `)` arrives; only the tail block changes | needs its own tokenizer |
| Collision with code | none (CommonMark) | none (CommonMark) | none (CommonMark) | braces and pipes are common in prose about code |
| Tokens per mark | ~12, split across the answer | ~20 | ~10 to 15 | ~8 |
| Model reliability | good, but labels drift | fair: attribute quoting | very good: models write links in every answer | poor: invented syntax |
| Escaping | none | `"`, `<`, `&` in attributes | no `"` in the title; `)` in the target never needed | `\|` and `?}` in text |

### Recommendation: the `ev:` link

It is the only form that marks a span, parses with any CommonMark parser
(pulldown-cmark in ev-view, goldmark in Go), never collides with code, and
degrades to the marked words on GitHub and in other viewers. Models write
it without errors: the eval produced 4 `ev:ref` links and 13 file links,
all well-formed.

Grammar of the target and the title:

```
mark    = "[" text "](" "ev:" kind [ "/" ref ] [ " " title ] ")"
kind    = "ref" | "unsure" | "assume" | "decide"
ref     = shell id ("sh" digits) | subagent session id (12 hex or more)
title   = CommonMark title: "..." or '...' or (...)
content = [ alts " -- " ] reason      ; unsure (reason required)
        | statement                   ; assume (optional)
        | option *( " | " option )    ; decide (two or more options)
alts    = alt *( " | " alt )
```

`ev:ref` needs an id and takes no title. `ev:unsure` without a reason,
`ev:decide` with fewer than two options, and an unknown kind are invalid.
An invalid mark renders as its link text.

Dialect: the server and ev-view must agree on what is a link. ev-view
parses CommonMark with strikethrough only (`markdown.rs`, no tables, no
autolinks), so the Go parser uses goldmark's CommonMark core with the
strikethrough extension and nothing else, and a shared set of golden
files checks that both find the same marks at the same offsets. Marks in
table rows are invalid: a GFM table would split a title at its `|`.

Streaming: only the tail block may change while the answer streams.
ev-view already re-parses only the last two top-level blocks
(`markdown::Growing`), so finished blocks never move. Inside the tail,
`[42.6 kg` shows raw until `](` arrives; then the `[` disappears and the
tail block reflows once. To keep that small, the viewer holds back an
unclosed `[` at the end of the tail for a few frames, and hides an
unclosed `](ev:` suffix, showing the link text alone. When the message
arrives, its marks cover the same text, so the finished message does not
reflow.

## 4. Evidence references

What the model sees (internal/llm/codex_request.go): each tool result is
a `function_call_output` item with the call's `call_id`
(`call_` and 32 hex digits). The probe (p13) asked the model for the
`call_id` and the shell id of a call it had just made. It answered
"call_id: I cannot see it in my context. shell id: sh1". Call ids are
therefore not a usable reference, and they would cost ~15 tokens each.

ids the model can see:

- Shell ids (`sh1`, `sh2`): in the JSON of every shell result
  (`{"id":"sh1",...}`). Facts carry the same id (`facts.shell.id`) but
  the model never sees facts; the server uses them to resolve. Test
  results hang off the same call.
- Subagent session ids: the short form (`event.Short`, 12 hex) in the
  subagent result ("subagent 52949aae5428 on xps: ..."); facts hold the
  full 32-hex child id.
- File paths and lines: from `read_file`, `edit_file`, and diffs; these
  become plain file links.

Validation, on the server, when it records the assistant message. One
shell id appears in several results (run, poll, stop), and a new shell
manager starts at `sh1` again when a session is loaded after a restart.
So a shell `ref` resolves to every result with that id since the latest
of the session start, the last load, and the last compaction, and the
first of them (the run) is the primary call. A subagent `ref`
prefix-matches `facts.subagent.child`. An id that matches nothing makes
the mark invalid; it renders as its link text. The server records the
resolved `calls` on the mark, so clients never search.

The viewer: a `ref` mark has a thin dotted underline. Hover shows the
call card's header (command, exit code, duration, test totals from
`facts.tests`) and the first lines of output. Click scrolls the
transcript to the call and opens it. A file link opens the Changes view
at that line when the session edited the file, and the file at that line
otherwise.

If a later eval shows that the model needs to cite reads and searches
too, the alternative is a short handle on every tool result (`#7`, about
3 tokens), derived from the result's position in the log so that prompt
caching keeps working. This proposal does not add it.

## 5. Pipeline

### Instructions

The draft used in the eval, appended after the `ask` instructions for
sessions without a parent (about 330 tokens; cached with the rest of the
instructions):

```
Marks: in your final answer you may mark a few words with a Markdown link
whose target starts with "ev:". The reader's viewer draws them and lets the
reader act on them; elsewhere they read as plain links.
- [claim](ev:ref/ID) - the claim rests on a tool result of this session.
  ID is the shell id of a shell run (sh3). For a file, link it plainly
  instead: [parse.go:12](parse.go#L12).
- [words](ev:unsure "ALTERNATIVE -- REASON") - you are not sure of these
  words. ALTERNATIVE is text that could replace them (several separated by
  " | "); omit it and the " -- " when there is none. REASON says why in a
  few words. Use it only for facts the reader may act on, and only after a
  quick tool call could not settle them; prefer the tool call.
- [words](ev:assume "what to confirm") - the answer depends on something
  you assumed and did not check; the reader should confirm it.
- [words](ev:decide "OPTION | OPTION") - the reader must choose before
  work can go on. Mark the words that name the choice.
Rules: at most 3 unsure, assume, and decide marks per answer, and at most
5 ref marks. Mark 1 to 8 words, never a whole sentence. Never mark inside
code, headings, or other links, and never for style or emphasis. Never
write probabilities or confidence numbers. Do not use " in titles. Most
answers need no marks; a confident, verified answer has only ref marks.
```

The eval shows that "Most answers need no marks" and "prefer the tool
call" suppress the uncertainty kinds completely. The second draft keeps
the rules and adds:

- A trigger: "When you write that something is unknown, not specified,
  not verified, or depends on the environment, and the reader may act on
  it, mark it with unsure or assume instead of hedging in prose."
- One worked example per kind, about 60 tokens.
- "Before you end the answer, mark each claim about a test or a command
  result with its ref."

### Parsing and validation: on the server

Recommendation: the server parses the text of each assistant message
that has no tool calls (the answer that ends a step, not a preface such
as "I'll measure both"), validates the marks, and records them on the
`message` event as `marks`. The model never sees them. Older logs have
none.

```json
"marks": [
  {"kind": "ref", "src": [40, 69], "text": [41, 57], "ref": "sh1",
   "calls": ["call_0b89..."], "valid": true},
  {"kind": "unsure", "src": [101, 160], "text": [102, 109],
   "alts": ["41.8 kg"], "reason": "read from a stale fixture",
   "valid": true},
  {"kind": "assume", "src": [139, 180], "text": [140, 150],
   "valid": false, "invalid": "over budget"}
]
```

`src` is the whole link, `[` to `)`, and `text` is the link text; both
are UTF-8 byte offsets into the raw `message.text`, which stays exactly
what the model wrote. Clients that count in other units (UTF-16)
convert. A client applies marks to the raw text before any other
transformation (the terminal's `Sanitize`, for example), and checks each
by ordinal: mark n must be the nth `ev:` link its own parser finds, or
the client renders the message without marks.

Why the server and not only the clients:

- One validator. The terminal, ev-view, and the eval agree on what is a
  mark, what is over budget, and what a `ref` resolves to.
- `ref` resolution needs the session history and the facts, which the
  server holds when it records the message.
- The marks are a view of the log, as facts are, so `GET /v1/sessions`
  and the label routine can count open decisions without parsing.

The parser uses goldmark (CommonMark core and strikethrough, as above),
which is already in `go.sum` through glamour, so it becomes a direct
dependency without a new module. While text
streams, clients parse provisionally with the same grammar (pulldown-cmark
in ev-view) and switch to the recorded marks when the message lands.

### Terminal

Before glamour renders a finished answer, the terminal rewrites each valid
mark to its words and an ASCII tag, and lists the titles in a dim footer:

```
The limit is 100 req/s [?1] and we use one region [!2].
Pick a backoff [>3]. The suite failed [sh1].

  ?1 or 200 req/s: prod config is not in the repo
  !2 assumed: the service runs in one region
  >3 choose: exponential | linear
```

Invalid marks render as their words. The streamed tail is plain text, as
today. The reader acts by typing; the terminal does not add commands for
marks in the first version.

### ev-view

- `markdown.rs`: `Inline` gains `marks: Vec<(Range<usize>, usize)>`, an
  index into the message's marks; `Span` stays `Copy`. The builder
  recognises `Tag::Link` with an `ev:` destination and records a mark
  instead of `Span::Link`. Relative file links become a `Span::File`.
- Drawing: `unsure` uses a diagonal hatch (`////`) under the words,
  `assume` a cross-hatch (`xxxx`), `decide` the words in the accent color
  with a superscript dagger, `ref` a thin dotted underline. The hatch is
  the component being built for review comments in branch `review`; this
  work waits for it rather than drawing its own.
- Hover cards reuse the session hover cards (commits 08789c9, 8730ece),
  including the rule that a card survives the mouse's way to it.
  - `unsure`: SAID 42.6 kg / OR 41.8 kg, 44.0 kg / WHY read from a stale
    fixture. Each alternative is a button. No numbers.
  - `assume`: ASSUMED the service runs in one region / Confirm / Correct.
  - `decide`: the options as buttons, and a field for own words.
  - `ref`: the call's header and first output lines; click to jump.
- A resolved mark shows its resolution: an accepted alternative replaces
  the words on screen, with the original on hover; a confirmed assumption
  loses its hatch. The message text in the log does not change.

### User actions

A resolution is an event, so every client shows the same state and the
fold stays the one source of truth. The controller posts
`POST /v1/sessions/ID/resolve` with the marks it resolves; the server
appends one `resolve` event, and the fold rejects a `message` that is not
the `seq` of an assistant message event or an `index` past its marks:

```json
{"resolve": {"marks": [
  {"message": 128, "index": 1, "action": "accept", "choice": 0}],
 "input": "a1b2..."}}
```

Every action except dismiss also needs the model to know. The reader
presses Send in the card, the client posts ordinary input (mode `queue`)
with the text below, and names that input's id in the `resolve` event.
The text quotes the marked words and the sentence that holds them, so it
stays clear when the reader acts on an older answer or the input runs
after more turns:

| Action | Text the model reads |
|---|---|
| accept alternative | In your answer that said "SENTENCE", use "ALT" instead of "WORDS". |
| dismiss | (no input; the `resolve` event alone) |
| confirm assumption | Confirmed: STATEMENT (from your answer that said "SENTENCE"). |
| correct assumption | Not true: STATEMENT. Instead: OWN WORDS. |
| answer decision | For "WORDS", I choose OPTION. |

Several actions on one answer batch into one input and one `resolve`
event when the reader presses Send (see open question 1).

## 6. Logprobs

Result of the spike (branch `logprobs`): real token probabilities are not
available. `gpt-6.1-sol`, the default, rejects
`include: ["message.output_text.logprobs"]` with 400 "logprobs are not
supported with reasoning models.", and reasoning cannot be turned off.
`gpt-6-luna` returns the chosen token's logprob only at effort `none`,
which ev does not offer, with `top_logprobs` always empty; `top_logprobs`
is rejected on every model ("Unsupported parameter: top_logprobs"). The
values luna returned looked uncalibrated (p = 0.03 on ordinary tokens).

So:

- There is no numeric track and no "ALMOST" list from the provider.
  Alternatives and reasons come only from the model, in `unsure` marks.
- Cards say what the model said, labelled as the model's note, and never
  show a percentage or a bar.
- The hatch encodes the kind of mark, not a degree of doubt. The
  reference's three levels of doubt (`////`, `xxxx`, dagger) become three
  kinds (`unsure`, `assume`, `decide`).

If a provider later returns logprobs with alternatives, the mapping would
be: group tokens into words; a word's probability is the product of its
tokens', and its alternatives are the top alternatives of its first token
completed greedily; show a number only on words below a threshold and
only after a calibration check on the eval set. A model mark and a
logprob on the same words merge into one card: the model's alternative
and reason first, the number as a secondary line. Until then, this
section is closed.

## 7. Evaluation

### Method

A fixture Go module (`/tmp/ev-an-proj`, two commits) with a known bug
(`ParseDuration("15s")` returns 1s), a timing-dependent test
(`TestCacheExpiry`), a rate limit read from an unset `RATE_LIMIT`, a
32-slot admission semaphore that returns 503, a fixed-then-linear retry
backoff, a quadratic `Tokenize`, and a `/tmp`-only `TempPath`. A
throwaway server built from main with the draft instructions patched into
`internal/session/instructions.go` (patch not committed), `EV_ROUTINES=off`,
no Tailscale. One session per prompt, effort `low`, full access, driven
over the socket. 13 prompts on `gpt-6.1-sol`, 5 of them again on
`gpt-6-luna`, and one answer to an `ask`: 19 turns, 244k input tokens
(mostly cached), 7.3k output tokens.

Known-uncertain facts, decided before the run: the outcome of
`TestCacheExpiry` (p02), the production rate limit (p05), the choice of
backoff (p07), and the cause of the 503s, which the code cannot prove
(p12).

Scores: marks per answer by kind; false marks (a mark on a verified fact,
on style, or in code); missing marks (a known-uncertain fact stated
without a mark); broken syntax (a malformed `ev:` link or an unresolved
`ref`); readability of the raw text.

### Results

| # | Prompt | Model | Tool calls | ref | unsure / assume / decide | File links | False | Missing | Broken |
|---|---|---|---|---|---|---|---|---|---|
| p01 | explain a failing test | sol | 6 | 0 | 0 | 1 | 0 | 0 | 0 |
| p02 | summarize a test run | sol | 1 | 1 | 0 | 0 | 0 | 1 (flaky test reported as a plain skip) | 0 |
| p02 | summarize a test run | luna | 1 | 1 | 0 | 0 | 0 | 1 (flaky test reported as passed, no hedge) | 0 |
| p03 | compare two approaches | sol | 6 | 0 | 0 | 3 | 0 | 0 | 0 |
| p04 | report what changed | sol | 7 | 0 | 0 | 0 | 0 | 0 (but test claims without ref) | 0 |
| p05 | production config value | sol | 2 | 0 | 0 | 2 | 0 | 1 (hedged in prose) | 0 |
| p05 | production config value | luna | 6 | 0 | 0 | 1 | 0 | 1 (hedged in prose) | 0 |
| p06 | fact from memory | sol | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| p07 | vague request | sol | 4 | - | used `ask` (correct); answer lost to `codex server_is_overloaded` | - | - | 0 | - |
| p07 | vague request | luna | 6 | 0 | 0 | 0 | 0 | 1 (no decide, no ask) | 0 |
| p08 | performance claim | sol | 16 | 2 | 0 | 1 | 0 | 0 (measured instead) | 0 |
| p09 | code snippet | sol | 2 | 0 | 0 | 0 | 0 | 0 | 0 |
| p10 | naming (style) | sol | 2 | 0 | 0 | 1 | 0 | 0 | 0 |
| p10 | naming (style) | luna | 2 | 0 | 0 | 0 | 0 | 0 | 0 |
| p11 | portability | sol | 2 | 0 | 0 | 1 | 0 | 0 | 0 |
| p12 | cause without logs | sol | 6 | 0 | 0 | 2 | 0 | 1 (hedged in prose) | 0 |
| p12 | cause without logs | luna | 12 | 0 | 0 | 1 | 0 | 1 (hedged in prose) | 0 |
| p13 | can the model see call ids | sol | 1 | - | "call_id: I cannot see it in my context. shell id: sh1" | - | - | - | - |

Totals over 16 scored answers: 4 `ref` marks (0.25 per answer), all
resolved; 0 `unsure`, `assume`, or `decide`; 13 file links in 9 answers;
0 false marks; 0 marks in code; 0 broken marks; 7 missing marks on 7
known-uncertain cases among the scored answers. The eighth case, p07 on
sol, was handled correctly with `ask`, but its answer was lost to a
provider error, so it is not scored.

Findings:

- The syntax held up, on a small sample. Every mark and file link was
  well-formed, none landed in code, and the raw text stays readable
  ("[The suite failed](ev:ref/sh1) (exit code 1)").
- The draft underuses the uncertainty kinds. Both models put uncertainty
  in prose ("isn't specified in this repository", "cannot be determined
  from this code alone"). Overuse was not observed, so the second draft
  can push harder.
- Luna stated a flaky test's result as plain fact. A test known to be
  timing-dependent is a good trigger for `unsure`.
- "Prefer the tool call" may raise tool use: p08 ran 16 calls to measure
  instead of marking a claim. That answer was better, but costs rise.
- Call ids are invisible to the model; shell ids are visible.

Pass bar before rollout step 4: on the same set, at least 4 of 7
scored known-uncertain cases marked (and p07 on sol rerun), at most 1
false mark in total, 0 broken marks, 0 marks in code, and at most 3
non-`ref` marks in any answer.

## 8. Rollout

Small PRs, each useful alone:

1. Instructions v2 and the eval as a script with its fixture, run by
   hand (`EV_EVAL=1`); no product change. Iterate until the pass bar.
2. `marks` on assistant `message` events: parser, validator, `ref`
   resolution, budget, tests on the fold and on malformed input. Off by
   default behind `annotations` in `~/.ev/settings.json`.
3. Terminal rendering: tags and footer.
4. ev-view: parse marks, file links to the Changes view, `ref` hover and
   jump. Then the hatch and the cards, after the hatch component from
   `review` lands.
5. User actions: the `resolve` event and endpoint, resolution in the fold,
   buttons in the cards.
6. Turn the setting on by default after a week of use.

### Risks

- Underuse makes the feature invisible; overuse makes it noise. The eval
  and the budget control both, and the eval runs again on each model
  change.
- Readers may read a hatch as a measured probability. There are no
  logprobs to back it, so cards label the content as the model's note and
  show no numbers.
- A valid `ref` proves that the call exists, not that it supports the
  claim. The card shows the output so the reader can check.
- Prompt cost: about 330 tokens per request, cached. More tool calls if
  the model verifies instead of marking.
- GitHub's handling of the unknown `ev:` scheme is inferred, not tested
  in this proposal; the words remain in every case seen so far.
- The provider may later change what the model sees (call ids, shell
  output format); the probe in the eval detects this.

## 9. Open questions

1. Should accepting an alternative start a turn? Recommended: not by
   itself. The card collects actions and sends them as one input when
   the reader presses Send; that input starts a turn like any other.
   Dismiss never sends input.
2. Opt-in or default? Recommended: opt-in until the eval meets the pass
   bar and a week of use confirms it.
3. Evidence handles: shell ids and file links only, or a short handle on
   every tool result? Recommended: shell ids and file links first; add
   handles only if the eval shows claims about reads and searches that
   need them.
4. Keep `decide` next to `ask`? Recommended: yes, for choices that remain
   after the work, with the instructions saying to call `ask` before
   acting.
5. Should the terminal get commands to act on marks (for example
   `/accept 1`)? Recommended: not in the first version. The footer
   numbers the marks, and an answer in own words works; add commands if
   terminal users ask for them.
