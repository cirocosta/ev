# Benchmark map: October 2026

This is an archived source survey. Links and external benchmark claims were
retained from PR 572 and were not re-fetched during the issue 581 source port.

Primary-source survey checked on 2026-10-28. This is a representative map, not a
usage ranking: we did not collect a population-wide corpus of model reports.
Coding-agent reports inspected from [DeepSeek][ds], [Anthropic][claude],
[Google][gemini], and [Qwen][qwen] repeatedly discuss SWE-bench and/or
Terminal-Bench. Their versions and protocols differ. Adjacent capability tests
below help diagnose a harness but do not measure an agent end to end.

## Read a score as an experiment

Record model snapshot and serving provider, benchmark/dataset commit, split,
scaffold/prompt/tool schemas, sampling and reasoning settings, context and output
limits, network policy, steps/time budget, repetitions, and verifier version.
A model name plus benchmark name is not a reproducible result. Distinguish
pass@1, success across repeated trials, resolved rate, and judge-based accuracy.
Do not compare base-model few-shot scores to instruct-agent scores as one setup.

## Agent and software tasks

| Benchmark | What the agent does and how it is scored | Official sources and rules to study | Lesson for ev |
| --- | --- | --- | --- |
| SWE-bench / Verified / Lite | Repair real repository issues; resolution requires the benchmark's tests to pass on the patch. Verified contains 500 human-validated instances. | [Repository](https://github.com/SWE-bench/SWE-bench), [Verified data](https://huggingface.co/datasets/SWE-bench/SWE-bench_Verified). Pin subset and Docker environment. The README warns of substantial Docker disk requirements. Result caching uses run and instance IDs; use a fresh run ID for each candidate. | Grade patches in clean environments, not the agent's modified test tree. Avoid stale cached passes. |
| SWE-bench Pro | Longer repository repair tasks; not another name for SWE-bench Verified. | [Public V2 protocol](https://github.com/scaleapi/SWE-bench_Pro-os/blob/main/v2/README.md). V2 has 642 tasks across 11 repositories; V1 is a different configuration. V2 specifies an offline agent, a 50-minute limit, and fresh-sandbox patch regrading with unchanged verification. | Separate setup network access from agent network access. Freeze verifier and task version. |
| DeepSWE v1.1 | Repository repair with patch collection and a separate verifier environment. | [Site](https://deepswe.datacurve.ai/), [repository](https://github.com/datacurve-ai/deep-swe). Official leaderboard setup uses mini-swe-agent; reference solutions are held out. | Separate agent execution, patch extraction, and pristine grading. Reproducing task tests alone does not reproduce the leaderboard scaffold. |
| Terminal-Bench | Complete terminal tasks such as configuring services, building software, and manipulating data; task-specific verification. | [Repository](https://github.com/laude-institute/terminal-bench), [docs](https://www.tbench.ai/docs), [Harbor runner](https://github.com/harbor-framework/harbor). Pin dataset version: 2.0, 2.1, 3.0 and 4.0 names must not be conflated. This survey did not establish every later edition's submission rules. | Test outcomes after real commands, not tool-call syntax alone. Capture environment, timeouts, and grader artifacts. |
| SWE-Lancer | Freelance software tasks and manager choices evaluated with task-specific grading. | [Current official repository](https://github.com/openai/preparedness/tree/main/project/swelancer). Its public offline-validated release has 198 tasks, not the original paper's 237. Docker images are large; official network restrictions require firewall changes and recommend an ephemeral VM. | Use disposable execution environments. Do not run benchmark firewall instructions on a personal workstation. |
| tau-bench / tau2 / tau3 | Tool-using dialogue under domain policy, with a simulated user and stateful backend. | [Original](https://github.com/sierra-research/tau-bench), [current repository](https://github.com/sierra-research/tau2-bench), [evaluation rules](https://github.com/sierra-research/tau2-bench/blob/main/docs/evaluation.md). Current versions include newer domains/modalities. Reward combines configured state/communication requirements; exact action trajectories are not universally required. | Grade durable state and policy compliance, not a preferred sequence of calls. Repeat tasks to measure consistency. Pin version and reward basis. |
| OSWorld | Perform desktop tasks in a VM; task-specific environment-state evaluators determine success. | [Repository](https://github.com/xlang-ai/OSWorld). VM setup, credentials, OAuth, proxies and task availability affect coverage. Verified leaderboard submissions require maintainer verification. | Separate native UI tests from headless tests. Capture screenshots and resulting application state. Never apply broad container-cleanup commands blindly. |
| WebArena | Navigate self-hosted websites and complete multi-step workflows; state-based functional evaluation. | [Repository](https://github.com/web-arena-x/webarena), 812 tasks in the original suite. Sites require reproducible setup and resets; demo sites are not a substitute. | Reset state between cases. Verify final effects, not narration of success. |
| BrowseComp | Find difficult web facts and provide answers; supplied evaluation uses a judge. | [Official evaluator](https://github.com/openai/simple-evals/blob/main/browsecomp_eval.py). Data/evaluation code is not a complete browsing agent. Pin the grader and inspect its parsing; we did not execute it. | Separate search capability, evidence quality, and judge correctness. Validate a scorer against known positive and negative examples. |

## Capability and context controls

The DeepSeek card cites MMLU-Pro, BigCodeBench and LongBench v2 for its base
model, and GPQA Diamond and HLE for its instruct model. Other entries below are
adjacent controls, not claims about that card's results.

| Benchmark | Task and metric/protocol distinction | Primary sources | Potential use |
| --- | --- | --- | --- |
| MMLU-Pro | Knowledge/reasoning multiple choice, up to ten choices. Pin prompt, few-shot count and answer extraction. | [Code](https://github.com/TIGER-AI-Lab/MMLU-Pro), [data](https://huggingface.co/datasets/TIGER-Lab/MMLU-Pro) | Knowledge baseline independent of orchestration. |
| GPQA Diamond | Expert science multiple choice on a defined subset. Sampling and subset matter. Dataset includes a contamination canary. | [Code](https://github.com/idavidrein/gpqa), [data](https://huggingface.co/datasets/Idavidrein/gpqa) | Reasoning control; a canary does not prove model decontamination. |
| Humanity's Last Exam (HLE) | Expert questions across subjects; text-only, multimodal and tool-enabled conditions differ. | [Code](https://github.com/centerforaisafety/hle), [data](https://huggingface.co/datasets/cais/hle) | Separate model capability from tool assistance and judge/extraction effects. |
| BigCodeBench | Executable code generation using practical libraries; 1,140 tasks, with a distinct 148-task Hard subset. | [Repository](https://github.com/bigcode-project/bigcodebench) | Test generated code with held-out tests in isolation, not just compilation. |
| LiveCodeBench | Time-windowed contest coding tasks; explicit releases and date cutoffs replace a moving latest dataset. | [Repository](https://github.com/LiveCodeBench/LiveCodeBench), [data](https://huggingface.co/datasets/livecodebench/code_generation_lite) | Track problem dates and model snapshot to reason about leakage. |
| LongBench v2 | Long-context multiple choice, 503 questions; reported context ranges are in words, not necessarily model tokens. | [Code](https://github.com/THUDM/LongBench), [data](https://huggingface.co/datasets/THUDM/LongBench-v2) | Long-document control; record truncation and tokenizer. |
| MRCR | Retrieve/disambiguate similar requests in multi-turn context. Uses a similarity score and required prefix, not plain exact-match retrieval. | [Official data and scorer](https://huggingface.co/datasets/openai/mrcr) | Context-position and identity-confusion stress tests. |
| RULER | Configurable synthetic long-context tasks; version, task, length and tokenizer are part of the setup. | [Repository](https://github.com/NVIDIA/RULER) | Controlled retrieval stress; not proof of repository navigation. |
| FrontierMath | Advanced mathematics, including distinct tiers and newer collections; access/reproduction constraints matter. | [Epoch](https://epoch.ai/frontiermath) | External reasoning control, not an ev tool-workflow benchmark. |
| ARC-AGI | Grid-transformation reasoning; editions, splits and attempt rules change. Specific edition rules were not fully verified in this survey. | [Repository](https://github.com/arcprize/ARC-AGI) | Useful adjacent capability test, low priority for harness iteration. |

AIME is often mentioned in model evaluations, but this survey did not verify an
official dataset and protocol for a specific competition year. An unspecified
"AIME score" is not enough to reproduce a run. Public static benchmarks also
need contamination caveats; public data does not establish train/test separation.

## What to borrow first

1. Keep a frozen oracle and known-positive/known-negative scorer tests.
2. Preserve complete trajectories, partial failures, timeouts, tool output, and
   final state. Missing evidence is not a zero-error run.
3. Use unique run IDs and fresh synthetic state; grade changes separately from
   agent execution when code edits are involved.
4. Compare scaffold/tool/prompt changes against the same tasks and seeds. Report
   success, retries, tokens and resource use separately; do not hide tradeoffs in
   one score.
5. Measure repeated success, not only eventual success after unlimited recovery.
6. For concurrency, measure actual overlap, bounded in-flight work, cancellation
   and failure draining. A benchmark's success rate does not prove safe parallelism.

Start with ev's small [codemode eval](codemode/README.md), then add representative
stateful workflows. Do not download and execute an entire benchmark on a host
without checking disk, credentials, licenses, network/firewall changes, and code
execution requirements. Code licenses do not automatically cover every dataset
or embedded repository. No external benchmark was executed for this survey.

[ds]: https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash
[claude]: https://www.anthropic.com/news/claude-sonnet-4-5
[gemini]: https://deepmind.google/models/gemini/pro/
[qwen]: https://qwenlm.github.io/blog/qwen3-coder/
