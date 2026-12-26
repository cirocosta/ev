# Exact d1ca6186 allocation suite

Mac ARM64, exact d1ca6186f98ecafc1241dac4c81f240cfc7656a1 clean detached source, locked release `cargo test --locked --release -p ev-desk --test desk_no_alloc -- --test-threads=1`.
80 passed, including `a_composer_with_an_active_goal_allocates_nothing`. Scripted steady allocation evidence, not native FPS. Build actually ran and executable is fingerprinted.
