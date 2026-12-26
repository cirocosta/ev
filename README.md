# #2258 fresh integration after #2260

Previous full proof manifest SHA256 `3c87f396f0138ddcdc2125bef73ef9817fad1662ebb4a3184fafb7a4d3085c96` is unchanged. This supplement validates the same final V4 patch on the newer base.

- Base `4e5ed9f65f781f9ab2a54af04c2d452de8d42e7c`, expected integration tree `18aec6474dac1d650a590f5197b207852796ed1b`.
- Exact identical patch SHA256 `8c535e69a7efef72fadf75f92e03a619b5c0834d4592969f2dd734cb3dbd80d5`.
- Base delta from f8e58f60 is only `crates/ev-session/src/peers.rs` and `peers/tests.rs` (31 additions, 8 removals). Candidate touched blobs remain `74f0fc3b6e112540e99bcae06b6babd360449fd1` (shell) and `87312eacb4e58c063f57b4acb74134928cde70d6` (GitHub).
- Re-run shell suite with prior exact unchanged ev-tools/dependency-subtree Release binary `2beb4708fa6fd36e967e64f42fcf509feb779f3f0b4975c72d63657f10119383`: 36 passed, 1 existing ignored, 0 failed. Log SHA256 `603f2ad41714796dfae20f1a881c90ef4bdd91da5d8d4010181cd9b1e7a2f803`.

All test execution uses only isolated task-owned synthetic data and fake local commands, no live GitHub or user sessions. No performance rerun: the final shell/consumer source is unchanged, and prior actual Mac V2 proof plus V4 disassembly remains applicable to the same source.

Fresh exact locked Release binaries built on base 4e5ed9 with V4 applied:
- ev-tools SHA256 `2beb4708fa6fd36e967e64f42fcf509feb779f3f0b4975c72d63657f10119383`, byte-identical to prior f8e58f60 binary; shell suite 36 passed / 1 existing ignored / 0 failed.
- ev-session SHA256 `2450518b03d513c0f49bee491edaf1f6aad01ecda7b7baf89f25936b4c3a0a08`, bugs:: all 32 passed / 0 failed; new #2260 `peers::tests::passive_folds_keep_a_bounded_number_of_bytes` 1 passed.
- `cargo fmt --all -- --check`, `git diff --check`, and `cargo clippy --locked --release -p ev-tools -p ev-session --features ev-session/perf --all-targets -- -D warnings` all pass on this exact integration. Same locked Release command and isolated environment as previous proof.
