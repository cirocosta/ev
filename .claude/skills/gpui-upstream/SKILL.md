---
name: gpui-upstream
description: Use when updating ev's gpui fork (github.com/cirocosta/gpui-upstream) to a newer upstream gpui release, rebasing ev's patches onto it, or adding a gpui patch for ev. Keeps the fork's main upstream-only and ev's changes on its ev branch, then repins ev.
---

# Keep ev's gpui fork current

ev-view builds on nanogpui (github.com/cirocosta/nanogpui), a minimal
port of gpui for macOS, pinned as the workspace `gpui` dependency.
gpui-upstream is the private fork that tracks gpui as published: it is
where upstream changes come from, to port into nanogpui by hand. The
repin steps below applied while ev pinned gpui-upstream itself; for
nanogpui, port the upstream change there and repin nanogpui instead.

The fork has two branches:

| Branch | Holds | Moves by |
| --- | --- | --- |
| `main` | gpui exactly as published to crates.io, plus the README notice | One import commit per upstream release; fast-forward only |
| `ev` | `main` plus ev's patches, one commit each | Rebase onto `main`; new patch commits |

Never commit ev changes to the fork's `main`. `git log main..ev` in the
fork must list every ev change.

## Check for a new release

```sh
curl -sS -H 'User-Agent: ev' https://crates.io/api/v1/crates/gpui | jq -r .crate.max_stable_version
grep -A2 'name = "gpui"' Cargo.lock | grep version
```

If the versions match, the fork is current; stop.

## Import the release on main

1. Create one AGI workspace for the fork:
   `agi workspace create gpui-fork --project ev --namespace ev --git-repository https://github.com/cirocosta/gpui-upstream --no-input`.
2. On `main`, replace the tree with the published crate, keeping the
   notice at the top of `README.md`:

   ```sh
   v=NEW_VERSION
   curl -sSfL -o /tmp/gpui.crate "https://static.crates.io/crates/gpui/gpui-$v.crate"
   notice=$(sed '/^# Welcome to GPUI!/,$d' README.md)
   git rm -rq . && git clean -fdq
   tar -xzf /tmp/gpui.crate --strip-components=1
   jq -r .git.sha1 .cargo_vcs_info.json   # the zed commit, for the notice and message
   rm .cargo_vcs_info.json
   { printf '%s\n' "$notice"; cat README.md; } > README.new && mv README.new README.md
   ```

3. Update the version and zed commit in the notice. Check that only the
   notice differs from the crate: `diff` the tree against the extracted
   tarball.
4. Commit as `import gpui NEW_VERSION as published to crates.io`, with
   the zed commit in the body. Push `main` without force; it only moves
   forward.

## Rebase ev's patches

1. Tag the commit that ev now pins, so older ev commits still build:
   `git tag -a ev-pin-SHORT_SHA FULL_SHA -m "pinned by ev before rebasing onto gpui NEW_VERSION"`.
   Push the tag before rewriting `ev`.
2. `git rebase main ev`. Resolve each conflict by the patch's intent.
   Drop a patch that upstream already contains, and say so in the ev PR.
   Keep one commit per patch, with subjects like `mac: ...`.
3. Check each commit: `git rebase -x 'cargo check -q --all-targets' main`.
   macOS patches compile only on macOS: build them on `macbook-air` from a
   `git archive` copy in a scratch directory.
4. Push with `git push --force-with-lease origin ev`. Only `ev` is ever
   force-pushed.

## Repin ev

1. In an ev workspace, set the `rev` under `[patch.crates-io]` in the root
   `Cargo.toml` to the new `ev` head.
2. For a rebase on the same gpui version, change only gpui's `source` line
   in `Cargo.lock`; `cargo update -p gpui` also moves unrelated
   dependencies. For a new version, raise the workspace `gpui` requirement,
   run `cargo update -p gpui`, and review every changed lock entry.
3. Verify:
   - `cargo check --locked --workspace --all-targets`
   - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
   - `cargo test -p ev-view`
   - `make install INSTALL_WORKERS=1`, which fetches the private fork for
     the worker container
   - On `macbook-air`, `ev-view perf` for the old pin and the new one,
     same machine, alternating. Report cases that change.
4. Open the ev PR with the upstream changelog link, the dropped and kept
   patches, and the perf comparison. Merge with `gh pr merge --rebase`.

## Add a patch

Branch from the fork's `ev`, make one commit for one change, and measure
it with `ev-view perf` against the current pin. Push it to `ev` (fast
forward), then repin ev as above. A patch that does not measurably help
ev does not belong on `ev`.
