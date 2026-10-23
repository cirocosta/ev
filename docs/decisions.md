# Decision tools

Native ev agents can consult Jev while they work. Three tools turn supplied
evidence into typed answers with probabilities:

| Tool | Use it to | Result |
| --- | --- | --- |
| `decide` | Choose between alternatives, score a rubric, or check a statement | Answers to your questions |
| `verify_claim` | Check whether source passages support a claim | Overall and per-source verdicts |
| `rank_evidence` | Find which passages address a query | Passage IDs ordered by relevance |

These tools use the executing machine's Typesafe connection, even when the
session's main model uses another provider. They are available to native
subagents too. Claude Code sessions use Claude's own tools and do not expose
these tools.

## Enable the tools

1. Open **Settings > Providers** on the executing machine and save the Typesafe
   API key.
2. In **Settings > Defaults**, select Typesafe for **Decisions**, enable the
   role, and set its hourly budget.
3. Ask a native agent to use one of the tools with relevant evidence. For
   example: "Use verify_claim to check this release claim against these two
   changelog passages. Report any disagreement."

The schema remains available when Decisions is disabled. A call then returns an
error that tells the agent to continue without Jev. Settings and credential
changes apply to subsequent calls, including in existing sessions.

All three tools share the Decisions budget with completion audits and goal
checks. One batch spends one call. The initial budget is 20 calls per hour;
agent calls can exhaust capacity needed by audits and goals. An attempt admitted
by the scheduler spends budget even if credentials or the request fail. Invalid
tool arguments do not spend budget. `EV_JEV=off` or `EV_ROUTINES=off` disables
these calls as well as completion audits. See [configuration](configuration.md).

Each call has a 20-second deadline, including time waiting for another Decisions
call. ev does not retry automatically. Disabling Decisions prevents new calls;
it does not cancel a call already running.

## Supply evidence

Jev receives only the text in the tool arguments. It cannot read files, fetch
URLs, search, or see the conversation automatically. The agent must gather and
supply relevant evidence first. Supplied text is sent to TypeSafe. Credentials
stay on the executing machine and are not part of tool arguments or results.

Tool calls and results are recorded in the session journal and survive reload.
Results report Jev's model and token usage separately from the main model's
usage. They do not create completion verdicts, grant permission, or execute an
action.

## Check a claim

`verify_claim` accepts one narrowly scoped `claim` and 1 to 7 `sources`, each
with a unique `id` and exact `text`. Example tool arguments:

```json
{
  "claim": "The new endpoint is enabled by default.",
  "sources": [
    {"id": "release-notes", "text": "The new endpoint is enabled by default."},
    {"id": "configuration", "text": "The new endpoint is disabled unless explicitly enabled."}
  ]
}
```

The result contains `verdict` for all sources together and `sources` with an
answer for each original ID. Every answer includes a choice, confidence, and
probabilities for these labels:

| Label | Meaning in the supplied text |
| --- | --- |
| `supported` | Supports the whole claim, including its qualifications |
| `contradicted` | Contradicts the claim without also supporting it |
| `mixed` | Contains both support and contradiction |
| `insufficient` | Does not establish the whole claim or contradict it |

The example presents conflicting evidence. Inspect both source answers as well
as the overall verdict; ev preserves disagreement. Support in a source does not
establish that the source is authentic, current, or factually correct. The agent
must investigate those questions separately.

## Rank passages

`rank_evidence` accepts a `query` and 1 to 8 `passages`, each with a unique `id`
and `text`. Example tool arguments:

```json
{
  "query": "How do I enable the new endpoint?",
  "passages": [
    {"id": "overview", "text": "The service exposes HTTP endpoints."},
    {"id": "setup", "text": "Set enable_new_endpoint to true in settings.json."},
    {"id": "unrelated", "text": "The logo uses a blue background."}
  ]
}
```

The result's `ranking` contains every passage ID, score, confidence, and level
probabilities. The fixed rubric is 0 for irrelevant text, 1 for useful context,
and 2 for text that directly addresses the query. Scores can be fractional.
Results sort by descending score; ties retain input order. No passage is
silently discarded. Use the IDs to read the original text before citing it.

Each passage is judged on its own. Relevance does not measure truth or source
quality, and counterevidence can be highly relevant.

## Ask custom questions

`decide` accepts a nonempty `state` string and 1 to 8 questions. Each question
has a unique `id`, a `type`, and `instructions`:

| Type | Additional input | Answer |
| --- | --- | --- |
| `choice` | 2 to 16 `options`, each with a unique `id` and `description` | Selected ID, confidence, probabilities for every option |
| `score` | 2 to 10 `levels`, ordered descriptions starting at level 0 | Expected score, confidence, probabilities keyed by level number |
| `noul` | No options or levels | Probability that the statement is true, from 0 to 1 |

For example, ask a choice and a separate evidence-sufficiency question in one
call:

```json
{
  "state": "A patch passes unit tests. The required database integration tests have not run.",
  "questions": [
    {
      "id": "next",
      "type": "choice",
      "instructions": "Which next step is supported by the evidence?",
      "options": [
        {"id": "test", "description": "Run the required integration tests before shipping."},
        {"id": "ship", "description": "Ship because the required verification is complete."}
      ]
    },
    {
      "id": "enough",
      "type": "noul",
      "instructions": "The supplied evidence demonstrates that all required verification passed."
    }
  ]
}
```

The result's `answers` object uses the question IDs. The second question is
another judgment from the same model and evidence, not independent verification.
For scores, use the requested `levels` to interpret the numeric keys; ev does
not repeat the rubric in the result.

Use concrete, balanced alternatives and one dimension per score. A `noul` near
0.5 signals uncertainty. Choice and score confidence describe the distribution,
not a guarantee of correctness. Gather evidence when uncertain; repeating an
unchanged question to seek confidence adds no new evidence. TypeSafe explains
these distinctions in its [confidence reference](https://docs.typesafe.ai/confidence).

## Limits and failures

All tool arguments must fit 64 KiB. `decide` state and the constructed state for
the other tools must fit 32 KiB of UTF-8 JSON/text. Oversized evidence is rejected,
not clipped. Claims, queries, question instructions, option descriptions, and
score levels allow at most 2,000 Unicode code points each. Source and passage text
allow at most 4,096 UTF-8 bytes each; their IDs allow 48 Unicode code points.
Custom question and option IDs must start with an ASCII letter and contain at
most 48 ASCII letters, digits, underscores, or hyphens.

ev rejects missing answers, invalid probabilities, unknown choice labels, and
scores inconsistent with their distributions. Provider error bodies are not
returned to the agent. A failed call leaves a failed tool observation; it is not
an uncertain answer and must not be used as evidence for a decision.
