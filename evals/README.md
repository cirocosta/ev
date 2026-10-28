# Evals and harness research

Start small, keep the oracle fixed, retain failed traces, and compare the same
work before and after a change. Paid live runs are opt-in and separate from the
normal test suite.

- [Codemode runner and experiment profiles](codemode/README.md)
- [Jev criteria and example experiments](jev/README.md)
- [Jev 24-request results](jev/results-2026-10-28.md)
- [First 30-run results](codemode/results-2026-10-28.md)
- [Benchmark map, October 2026](benchmarks-2026-10.md)
- [DeepSeek V4.1 Flash primary-source notes](deepseek-v4.1.md)
- [Bass dependency-graph and tracing ideas](bass.md)
- [Structured concurrency proposal](concurrency-design.md)

The concurrency document is a design, not an implementation. Live raw evidence
belongs in ignored scratch; do not commit credentials, model journals, executables
or synthetic run directories. External benchmark code is untrusted code and may
require large images, credentials, privileged VMs or network/firewall changes;
reading a benchmark's instructions does not authorize running it.
