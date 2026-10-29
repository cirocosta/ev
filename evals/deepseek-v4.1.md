# DeepSeek V4.1 Flash: harness research

Historical source inspection: 2026-10-28. This archive preserves the original
research claims and links; the source port does not re-fetch external sources.
Separate model-author guidance, serving-provider behavior, and experiments in ev.

## Model identity

The [official card](https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash) and
[OpenRouter snapshot](https://openrouter.ai/deepseek/deepseek-v4.1-flash-1017)
describe the same family. OpenRouter calls its variant the October 17, 2026
snapshot; this does not establish byte-identical weights or inference settings
relative to the Hugging Face release. Record the served model ID and routing.

## Scaffold comparison

The [51-page technical report](https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash/resolve/main/DeepSeek_V41_Tech_Report.pdf)
was fetched as a PDF and parsed. Table 4 on page 35 reports:

| Scaffold | DeepSWE v1.1 resolved | Terminal-Bench v2.1 pass@1 |
| --- | ---: | ---: |
| DeepSeek Harness Minimal | 72.6 | 90.6 |
| DeepSeek Harness Standard | 70.5 | 85.8 |
| DeepSeek Harness PTC | 67.6 | 85.8 |
| mini-SWE | 74.2 | 90.3 |

Appendix B.1, pages 47–48, describes Minimal as one `bash` tool, Standard as 26
initial function tools, and PTC as TypeScript `run_code` over 24 underlying tools.
The comparison changes native prompts, tools and turn-taking logic, not one
isolated feature. It does not prove that ev's Lisp is worse or better.

The runs use Linux containers, a 1M-token context, temperature 1.0, top-p 0.95,
maximum reasoning effort and up to 500 generation rounds. DeepSWE uses eight
samples per task; Terminal-Bench uses three and runs offline. The report adds no
experimental system prompt beyond each runtime/integration. Its custom harness
build is not identified as a public commit. Higher reasoning effort is not
monotonically better at every intermediate setting in its coding-agent runs.

Sources: [reproduction instructions](https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash/blob/main/evaluation/README.md),
[DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness),
[mini-swe-agent](https://github.com/SWE-agent/mini-swe-agent),
[DeepSWE](https://github.com/datacurve-ai/deep-swe).

## Encoding and reasoning context

The card supplies no Jinja chat template. Its
[encoding reference](https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash/blob/main/encoding/README.md)
documents DSML tool tags, including leading spaces in V4.1 tag names. String and
JSON parameters have different encodings. Multiple invocations can occur in one
call block; tool results follow the corresponding call order. The reference
preserves prior thinking in thinking-mode tool conversations for multi-step
context.

For self-hosting, study [deepseek-recipe](https://github.com/deepseek-ai/deepseek-recipe).
Do not inject raw DSML into OpenRouter messages: its serving layer may own that
conversion. Do not equate ev's bounded visible thinking journal with provider
replay. Capture limits must not silently remove reasoning required for replay.

The reference encoder describes numeric effort 1–100, with aliases low=50,
high=75 and max=100. The card evaluates instruct at 100 and recommends large
context/output budgets for local inference. This does not establish OpenRouter's
parameter mapping or serving limits. Inspect the actual provider contract first.

## Why codemode still matters

Task score is only one dimension. Ev's explicit programs and nested-call records
provide inspectable structure, logical budgets, local data reduction, and a path
to custom visualizations and controlled scheduling. A shell script can obscure
intermediate operations. Those benefits do not make tools sandboxed or effects
reversible. Existing eager calls remain serial; staged deferred reads are
separate from a general DAG executor.

A structured concurrency primitive could keep dependency scheduling, bounded
in-flight work, cancellation, result collection, and per-node progress inside ev
rather than generated shell job control. That is a design objective, not a
capability implemented by the instruction changes in this experiment.

Compare correctness, recoverability, trace completeness, explainability, cost and
execution overlap separately. Do not sacrifice the observability objective merely
to reproduce a shell-only benchmark score; do not assume observability alone
establishes task reliability either.

## Experiments to separate

- Direct calls, optional codemode, and forced codemode on the same tasks and
  permissions. Denied shell under `ask` cannot establish full-access preference.
- Concise grammar, task-shaped recipes, result-shape guidance, and repair
  diagnostics separately, then crossover promising contributions.
- Expressed read fan-out versus actual scheduler overlap and failure draining.
- Provider reasoning replay across multi-tool turns, separately from visible
  thinking capture and one-turn answers.

These are hypotheses, not claims that external results transfer to ev. See the
[benchmark map](benchmarks-2026-10.md) and [local eval](codemode/README.md).
