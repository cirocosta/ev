# Evals and harness research

Start small, keep the oracle fixed, retain failed traces, and compare the same
work before and after a change. Paid live runs are opt-in and separate from the
normal test suite. The historical budgets of 30 DeepSeek sessions and 24 Jev
requests are exhausted. New paid runs need a separately authorized budget.

Live runners are intended only for an owned disposable microVM, never a personal
host. The caller must confirm that boundary with `--disposable-vm`; the flag is an
acknowledgment, not VM detection or a host sandbox. Codemode sessions use
`full-access` so shell/Python and native tools can be compared fairly. Provision
only the credentials and files needed by the trial; VM teardown owns general
descendant containment. Local unit tests use synthetic files and loopback peers
and do not require a VM or paid service. Historical ask-mode results remain
separate; these changes do not remove the product's `ask` permission mode.

- [Codemode runner and experiment profiles](codemode/README.md)
- [Jev criteria and example experiments](jev/README.md)
- [Jev 24-request results](jev/results-2026-10-28.md)
- [First 30-run results](codemode/results-2026-10-28.md)
- [Benchmark map, October 2026](benchmarks-2026-10.md)
- [DeepSeek V4.1 Flash primary-source notes](deepseek-v4.1.md)
- [Bass dependency-graph and tracing ideas](bass.md)
- [Staged read resolution and future proposals](concurrency-design.md)

The concurrency document separates the staged defer/resolve slice from future
ref/agent proposals. Historical paid screens did not exercise deferred reads.
Live raw evidence
belongs in ignored scratch; do not commit credentials, model journals, executables
or synthetic run directories. External benchmark code is untrusted code and may
require large images, credentials, privileged VMs or network/firewall changes;
reading a benchmark's instructions does not authorize running it.
