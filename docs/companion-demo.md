# Live companion sidebar verification

The demo uses Python's standard library, a real scratch ev server, and a
loopback-only deterministic model. All investigation evidence is explicitly
synthetic. It does not execute benchmarks or establish production performance.
Screenshots show the real native viewer, not a reconstruction.

## Run privately

Build from this worktree into an isolated directory; never replace `~/go/bin/ev`:

```sh
GOBIN=/tmp/ev-companion-check/bin make install
python3 scripts/companion-demo.py \
  --ev /tmp/ev-companion-check/bin/ev \
  --directory /tmp/ev-companion-demo-$(date +%s) \
  --spacing 3 --hold
```

The evidence directory must be new. The script creates independent `EV_STATE`,
`EV_HOME`, an empty Codex directory and workspace. Settings disable Tailscale
and memory and select `ai-model-router` for both the root and `routines.provider`.
`EV_ROUTER_URL` points to the local fixture. Its key is a meaningless fixture
value, not a provider credential. The subprocess environment is allowlisted;
the script never stops a shared server or copies personal credentials.

The fixture streams real Chat Completions responses and records request bodies
and replies in `requests.jsonl`, without Authorization headers. The private
Unix-socket API needs no bearer token. Six conversation turns identify their
measurements and conclusions as supplied synthetic evidence.

The script asserts:

- Separate durable root observations and companion exchanges exist.
- Six grounded milestones reach the root projection.
- Companion requests have no tools and preserve exact prior message prefixes.
- New source sequence ranges advance without re-reading prior root evidence.
- Unchanged refresh makes zero model calls.
- Restart recovers identical sidebar data, without inference on unchanged input.

Only after these checks pass does it write `evidence.json`. Stable request
prefixes demonstrate cache-friendly input, not actual upstream cache billing.
With `--hold`, the private server and fixture remain live for screenshots;
Ctrl-C cleans up only the subprocesses the script owns.

## Inspect and capture the native UI

After PASS, open the generated root with the installed viewer, substituting the
printed evidence directory:

```sh
. /tmp/ev-companion-demo-123/view-env.sh
EV_VIEW_THEME=dark /tmp/ev-companion-check/bin/ev-view open --local \
  "$(cat /tmp/ev-companion-demo-123/session-id)"
```

Verify Goal, Summary, and the four newest Timeline entries. Expand the timeline,
then click a milestone and confirm it reveals the supporting recorded source.
Check both a normal and narrow inspector. Keep the fixture disclosure visible.

Capture only this scratch viewer's native window. On macOS, after obtaining its
CoreGraphics window ID (not an accessibility identifier):

```sh
screencapture -x -o -l "$WINDOW_ID" /tmp/companion-collapsed.png
# Expand the actual control, then:
screencapture -x -o -l "$WINDOW_ID" /tmp/companion-expanded.png
```

Screen Recording and Accessibility permissions may be required; do not automate
permission consent or capture unrelated desktop windows. If unavailable, report
the limitation instead of substituting a mockup.

## Report

Record the build, command, evidence directory, root/companion IDs, prefix and
restart assertions, and genuine screenshot paths. Supplemental Linux verification
can run the same fixture with a private cross-built binary and state over SSH;
it does not establish native macOS UI behavior. Report skipped checks explicitly.
