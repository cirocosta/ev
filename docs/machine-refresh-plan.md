# Manual machine refresh

## Proposal

Add a small text **Refresh** action at the right of the machine page's header, available even when the machine is offline. While checking it reads **Refreshing…** and ignores additional clicks. Keep existing data visible; show the connection/discovery error in the existing header error area if checking fails, and allow another try.

A refresh must do more than repaint or poll the old URL:

1. Wake the existing machines feed immediately and force discovery, bypassing its minute-long discovery interval and the local server's five-second discovery cache.
2. List the freshly discovered servers, preserving last-known sessions for unavailable machines through the existing `remember` logic. Publish this through the normal listing path so the sidebar and shared clients agree with the page.
3. Reply to the requesting page with its newly discovered server (or an actionable discovery/unavailable error). Rebind that page's health poll to the fresh client, immediately fetching host metrics, activity, and the machine report. Finish the busy state when this health check completes. Preserve history, scroll position and session pagination.

All network work stays on feed threads. A bounded wake-up channel limits queued requests; repeated clicks on a busy page do nothing, and a full queue reports an error rather than stranding a requester. Refresh wakes the worker without waiting for its next timer; it does not cancel an already-running listing. A dropped view cannot leave a UI task updating a different page. Existing periodic discovery/listing behavior remains the default. A forced discovery request still respects the existing trusted-local restriction and bounded probe timeouts; concurrent forced HTTP requests serialize under the existing discovery lock. No new dependencies, persistent state, protocol event types, or global connection manager.

Discovery failures go only to the requesting page, never replacing the shared sidebar listing with an error. Fresh endpoints invalidate the old conditional-listing cache. The page cancels its old health delivery before refreshing and rebinds its existing Memory panel too. Rebinding cancels old memory listing/watch delivery, rejects old mutation completions, and preserves drafts. If writes were in flight, a panel-level warning asks the user to check whether they applied; uncertain writes are never replayed. Failed health requests retain the last successful host, activity and report; a partial process-report failure remains visible in the header.

## Verification

- First prove the discovery-cache problem with a failing Go regression: a cached offline peer becomes reachable, ordinary discovery stays cached, forced discovery probes again. Check forced discovery is forbidden to untrusted callers and errors do not poison the cache.
- Rust client wire test for forced discovery, feed wake/completion and offline/recovery coverage, and page tests for busy/error/retry behavior and endpoint rebinding where practical.
- `make fmt check test`, `make view-check view-test`, `make view-perf` (include results and any load-related caveat in the PR).
- Scratch install with private `EV_STATE`/`EV_HOME`; exercise local and remote machine checks without replacing installed binaries or shared servers. Document any unavailable remote verification explicitly.
