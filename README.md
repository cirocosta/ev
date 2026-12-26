# #2256 / #2258: wait for real machine-output EOF

This is a task-owned local synthetic fixture, not a live GitHub reproduction. It demonstrates an ordering counterexample with exactly the reported "GitHub returned unreadable JSON" message; it does **not** prove that this was the cause of the original flaky test. No provider, user session, account, network request or production action participated.

## Reproduce

Red source: exact main `41391751a276c92d1c460e6b6694fd8b15a619fa` + test-only `shell-eof-red.patch`. Apply it in a disposable checkout. The original fixture additions are also included individually. Build locked Release test binaries, then run each exact registered test in a task-owned isolated environment (PATH=/usr/bin:/bin, HOME/EV_HOME/CODEX_HOME/TMPDIR/XDG_CONFIG_HOME pointing to disposable directories).

```sh
cargo test --locked --release -p ev-tools --lib \
  shell::construction_tests::exited_process_does_not_end_its_utf8_output_stream \
  -- --exact --nocapture --test-threads=1
cargo test --locked --release -p ev-session --features perf --lib \
  bugs::github::tests::machine_json_waits_for_stdout_after_parent_exit \
  -- --exact --nocapture --test-threads=1
```

Both exact registered red tests failed exit 101, not a timeout. First, a real local shell leader exits 0 while its descendant retains stdout behind a controlled file gate. At the first observation, the pipe is pending even though the leader has exited. Release the gate only after the observation, wait for EOF, then concatenate both chunks: source café becomes caf��. Second, the actual bug-report GitHub API consumer calls a local fake command; the command emits an incomplete JSON prefix, exits, and a task-owned descendant holds the suffix behind a gate. Old consumer returned unreadable JSON before release after 0.11 s. Both local descendants have finite independently bounded waits and are cleaned up by their owned shell Manager/process.

Red fixture/binary/log hashes:
- UTF-8 fixture `41cb827dbde5a799ab026fc905c72a191c0e208ced986d4708d20a438ac5f251`, Release binary `2d7c3b32e70b4ed5246e8abdd589787a9c13765a9c4eea59ee5e82834921cb8f`, log `95fb153817318cbb1d3e83c7de2b1e4f88a4fe8aa5649b7f9a342a710ee80b84`.
- GitHub fixture `c3dd66550692f7cddc2c5c9a8a9b879c0f1657297f35ff1ead546548f4bada0d`, Release binary `a2bd6ea17acddefa97da1176b04c412516a1c0ae4161477c2e786aeb5415db38`, log `134deef27e2f9f9374d5a34605b85f01518d6838c08749a139f408415bc12361`.

Candidate V2 exact base `34177a9a81b6c6f070b7d6c2bab1ead0501ac773`, tree `f397f8d4854aa6c773d88cb529c8e434e98b18d8`, patch `57bcaf6bf62e85514d4adfc4a7a75a6027a14e151707f75c1bbfda6c1ca12b32`. Actual XPS Release shell suite filter (construction, ordinary tool and worker) 36 passed, 1 existing ignored. All bug-report fixtures 31 passed, including actual delayed completion, cancellation while pending, invalid UTF-8, valid JSON prefix held past deadline, and existing oversized page same-cursor retry. Strict machine output preserves split characters; ordinary exit-flush still intentionally yields caf��. EOF-before-exit/stop grace/serialized field shape controlled.

## Actual macOS performance proof (V2 exact source)

This measured the exact V2 shell implementation; final V4 subsequently changes the one-byte lossy-decoding boolean to a one-byte typed encoding enum to satisfy strict lint and adds GitHub test controls. Do not treat the measured V2 binary as the exact V4 final binary. The new machine mode is a correctness capability, not an equivalent baseline for delayed output.

Included task-only probe source and insertion script adapt only the constructor/observer arguments. Build exact baseline and candidate with the same probe appended to the existing shell construction test module, locked Release, then verify `--list` and hash the distinct executables.

- Baseline `34177a9a81b6c6f070b7d6c2bab1ead0501ac773`, binary SHA `c8755f820a220eb02d0218116658dcdffdbaede6b399e6a0badcf0a953d00993`.
- Candidate V2 exact tree above, binary SHA `c7aa2a66cbfdf5676103fe977fbed6bc43cb85f51467bf3dd9f1b4145618d385`.
- Mac M6, quiet serial trials. For each workload, order baseline ordinary, candidate ordinary, candidate machine, candidate machine, candidate ordinary, baseline ordinary. All actual output assertions passed.
- Actual local process runs 100 per trial, real shell start, 64-byte stdout, actual reader and exit, cleanup. p50 baseline 1.305 / 1.295 ms, candidate ordinary 1.303 / 1.296 ms, candidate machine 1.296 / 1.291 ms. p95 baseline 1.397 / 1.336 ms, candidate ordinary 1.363 / 1.342 ms, candidate machine 1.333 / 1.350 ms.
- Isolated observation CPU workload seeds a synthetic 64-byte buffer into one real exited/EOF process for each call, then uses actual process observation/UTF-8/ownership transfer. Not whole-process latency. 2M calls per run: base 64.5 / 50.9 ns; candidate ordinary 58.2 / 52.1 ns; candidate machine 57.6 / 57.2 ns. First run warming noise; no categorical speedup claim.
- Actual EV Profiler 30M identical synthetic observations in each of three captures: baseline ordinary 1,564 samples, 52.0 ns/call; candidate ordinary 1,543 samples, 51.4 ns/call; candidate machine 1,710 samples, 56.9 ns/call. New mode's extra deadline clock costs about 5 ns in this isolated workload, not material in complete local process path. No FPS, provider latency or allocation-count claim.
- Actual profiler binary SHA `9a2fc2f40cf9cd22422573d4bcb667789e7636ea3ec51b199a396682f617d686`, self-built prior task-owned EV Profiler. Exports contain only the owned benchmark executable process IDs 54251, 54283, 54297; raw recording.trace excluded.

Probe command:

```sh
# Use the appropriate disposable baseline or candidate checkout.
python3 shell-eof-perf-insert.py shell-eof-perf-probe.rs base # or head
cargo test --locked --release -p ev-tools --lib --no-run
# exact binary path from Cargo's Executable line:
EV_SHELL_MODE=ordinary EV_SHELL_SCENARIO=run EV_SHELL_CALLS=100 \
  /path/to/ev_tools-test --exact shell::construction_tests::matched_output_observation_probe \
  --ignored --nocapture --test-threads=1
# Use the same isolated environment; candidate also accepts machine.
EV_SHELL_MODE=ordinary EV_SHELL_SCENARIO=observe EV_SHELL_CALLS=30000000 \
  DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer \
  ev-profiler record /path/to/new-capture -- /path/to/ev_tools-test \
  --exact shell::construction_tests::matched_output_observation_probe --ignored --nocapture --test-threads=1
ev-profiler summary /path/to/new-capture --track all
ev-profiler top /path/to/new-capture --track all
```

The performance probe is not production source and is excluded from the proposed patch. 

## Final exact V4 integration

Base `f8e58f60f1e97a483a6bb8b2ef7f3dea8c43b196`, expected integration tree `eb89951110239c9a8a345fd0d65f45ce646f4e0b`, patch SHA `8c535e69a7efef72fadf75f92e03a619b5c0834d4592969f2dd734cb3dbd80d5`. Patch applies identically on earlier d7a667; intervening change touches only unrelated peer file-key code.

XPS final locked Release exact impacted libraries, actual registered distinct executables:
- ev-tools `2beb4708fa6fd36e967e64f42fcf509feb779f3f0b4975c72d63657f10119383`: shell filter 36 passed, 1 existing ignored, 0 failed.
- ev-session `7440d55c5111fc07438bb8e5ebcc4e533a27ef3f839887823b3680c02f34a2fa`: all bugs:: fixtures 32 passed, 0 failed.
- Final adds valid JSON from nonzero exit 7 rejection and correctly encoded literal U+FFFD acceptance alongside actual malformed raw 0xFF rejection. Both red controls pass in strict machine path, ordinary exit-flush unchanged.
- `cargo fmt --all -- --check`, `git diff --check`, and `cargo clippy --locked --release -p ev-tools -p ev-session --features ev-session/perf --all-targets -- -D warnings` all pass.
- Test-only V2 vs final V4 actual XPS Release `<ev_tools::shell::Process>::observe` symbol: both 4,159 bytes and 893 instructions, identical mnemonic sequence (not a claim of byte-identical relocated operands). Rustc 1.99.1 measures bool and OutputEncoding both size 1 alignment 1. This corroborates no generated instruction-shape change from the typed encoding lint fix; native performance captures remain correctly attributed to V2.

Final test command against exact checkout with the isolated task-only environment described above:

```sh
cargo test --locked --release -p ev-tools -p ev-session --features ev-session/perf --lib --no-run
/path/to/ev_tools-test shell --nocapture --test-threads=1
/path/to/ev_session-test bugs:: --nocapture --test-threads=1
```
