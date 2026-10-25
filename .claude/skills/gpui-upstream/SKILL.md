---
name: gpui-upstream
description: Use when looking at upstream gpui (Zed) for a fix or idea to bring into ev-gui, ev's own UI framework in crates/ev-gui*, or when refreshing the private reference fork github.com/cirocosta/gpui-upstream with a newer gpui release.
---

# Bring upstream gpui changes into ev-gui

ev-gui (`crates/ev-gui` and the `ev-gui-*` helper crates) is ev's own UI
framework. It started as Zed's gpui 0.2.2 and now changes freely for
ev: there is no fork to rebase and no API to keep in step. Upstream is
a source of fixes and ideas, ported by hand when they help ev.

The private fork github.com/cirocosta/gpui-upstream keeps gpui as
published on `main` (one import commit per crates.io release), so
upstream changes can be read as plain diffs. Its `ev` branch holds the
two macOS patches ev-gui started with.

## Check for a new release

```sh
curl -sS -H 'User-Agent: ev' https://crates.io/api/v1/crates/gpui | jq -r .crate.max_stable_version
```

The fork's README names the version on its `main`. If they match, there
is nothing new.

## Import a release into the reference fork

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
   jq -r .git.sha1 .cargo_vcs_info.json   # the zed commit, for the notice
   rm .cargo_vcs_info.json
   { printf '%s\n' "$notice"; cat README.md; } > README.new && mv README.new README.md
   ```

3. Update the version and zed commit in the notice, commit as
   `import gpui NEW_VERSION as published to crates.io`, and push `main`
   without force.

## Port a change into ev-gui

1. Read the upstream diff (`git diff OLD_IMPORT NEW_IMPORT -- src/PATH`
   in the fork) and decide whether ev-gui still has the code it touches;
   much of gpui is gone or rewritten in ev-gui.
2. Port the fix by intent into `crates/ev-gui`, in ev's style, as one
   commit that names the upstream change.
3. Verify with the viewer gate: `make fmt check test` on Linux, and on
   macOS `ev-view perf` for the base and the change on the same machine.
