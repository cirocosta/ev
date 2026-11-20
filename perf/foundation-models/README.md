# Foundation Models activity summary probe

The [eight synthetic cases](activity-summary.jsonl) are frozen for the
[#1103 evaluation](https://github.com/cirocosta/ev/issues/1103#issuecomment-7027639260).
Each record holds a typed evidence packet, a deterministic sentence and
negative controls. The probe passes only the packet and fixed instructions
to Apple's on-device system model. It creates a fresh session for each case.
[Apple's guided generation documentation](https://developer.apple.com/documentation/foundationmodels/generating-swift-data-structures-with-guided-generation)

## Run from the repository root

Use a Mac with a Foundation Models SDK. The probe also builds with older
SDKs so you can validate the fixtures before you have an eligible runtime.

~~~sh
mkdir -p .agi.local/issue-1103
probe=.agi.local/issue-1103/probe
xcrun swiftc -parse-as-library perf/foundation-models/Probe.swift -o "$probe"
"$probe" --validate
"$probe" completed-turn-with-test-failure
"$probe"
~~~

`--validate` checks case names, packet shape, and distinct evidence IDs.
The last two commands exercise one case in its own process and all cases
in one process. For repeated runs, keep the first request in each process
separate from later requests. A new process can still find a warm system
model. Measure intentional prewarming as a separate arm. Run the same
binary and corpus online and offline after the model assets are ready.
Record OS and build, chip and RAM, SDK and Swift versions, revision, and
SHA-256 digests of the corpus and binary. Inspect the runtime context
budget separately from timed requests.
[Apple's context-budget guidance](https://developer.apple.com/documentation/technotes/tn3193-managing-the-on-device-foundation-model-s-context-window)

Each generation emits one JSONL record with case, status, request time
in milliseconds, and either the generated sentence and claims or a model
error. Request time includes session construction and response validation.
Measure process time separately. Report sample counts and p50/p95 by arm.
Exit 2 and a status record identify unavailable SDK, OS, or model. Exit 1
identifies input errors or at least one failed generation. Use a process
deadline for a bounded run and record timeouts separately.

## Score the output

Compare the sentence and claims by meaning with the deterministic
sentence in each fixture. Count unsupported claims, missed required
facts, and wrong attribution separately. Score statements about missing
evidence against packet coverage. For each supported event claim,
check that the cited IDs actually support it. The swapped-process
controls use valid IDs that support different facts. The probe checks
response shape and ID membership. Score semantic support and attribution
by hand. Inspect `model_error` records for refusals. Tally refusals,
other errors, and timeouts separately from completed-response quality.

Use only the synthetic data in evaluation reports. An eligible Mac is
required for inference, offline verification, and frame measurements
during the [active Desk replay](https://github.com/cirocosta/ev/issues/1070).
