# Offscreen question header evidence

Synthetic question fixture, Apple Silicon Metal/CoreText at 2x. No user data or foreground window. Before: e15bfbbece644195620cc3b27f23098d24a28e1c with only the capture fixture applied. After: c517a59e458642ab5279db8439684d1d656535e1.

- Narrow: 640 × 900 logical, 272pt sidebar.
- Minimum: 640 × 420 logical, 480pt sidebar.
- Wide 1200 × 900/272 sidebar screenshots were byte-identical on both revisions (SHA-256 c6fae1f7a2afaef3517e1bb75cc246d70e036957f356397567fb94478d4d9546).

Reproduce with `EV_QUESTION_HEADER_CAPTURE=/tmp/question-header cargo test --locked -p ev-desk --lib auto::question_header_capture::question_header_captures -- --ignored --exact`. The minimum-size question body has pre-existing clipping (including Next question); the fix only reflows the header, where both actions and progress now fit.

Evidence-only branch, not intended for merge.
