package browser

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"testing"
)

func TestAttachPageRollsBackAndRetriesSetup(t *testing.T) {
	for _, failure := range []string{"Page.enable", "Emulation.setDeviceMetricsOverride"} {
		t.Run(failure, func(t *testing.T) {
			failed := false
			generation := 0
			r, commands, mu := scriptedRuntime(
				t,
				func(method string, params json.RawMessage) (any, bool) {
					if method == "Target.attachToTarget" {
						generation++
						return map[string]any{
							"sessionId": fmt.Sprintf("session%d", generation),
						}, true
					}
					if method == failure && !failed {
						failed = true
						return map[string]any{"code": -1, "message": "setup failed"}, false
					}
					if method == "Target.detachFromTarget" {
						var detached struct {
							SessionID string `json:"sessionId"`
						}
						if err := json.Unmarshal(
							params,
							&detached,
						); err != nil ||
							detached.SessionID != "session1" {
							t.Errorf("wrong detached session: %s", params)
						}
					}
					return standardResponse(method, params)
				},
			)
			p := r.active
			p.sessionID = ""
			r.active = nil
			r.sessions = make(map[string]*pageEvents)
			r.cdp.handler = r.handleEvent
			oldEvents := p.events
			oldEvents.loaded["stale"] = true
			p.refs["e1"] = nodeRef{backend: 1}
			if err := r.attach(t.Context(), p); err == nil {
				t.Fatal("setup unexpectedly succeeded")
			}
			if p.sessionID != "" || len(r.sessions) != 0 || r.active != nil {
				t.Fatalf(
					"partial attachment retained: session=%q mappings=%d active=%v",
					p.sessionID,
					len(r.sessions),
					r.active,
				)
			}
			mu.Lock()
			detached := slices.Contains(*commands, "Target.detachFromTarget")
			mu.Unlock()
			if !detached {
				t.Fatal("failed session was not detached")
			}
			if p.events == oldEvents || len(p.refs) != 0 {
				t.Fatal("failed attachment retained event state or refs")
			}
			if err := r.attach(t.Context(), p); err != nil {
				t.Fatal(err)
			}
			if p.sessionID != "session2" || r.sessions["session2"] != p.events || r.active != p {
				t.Fatal("retry did not attach a fresh session")
			}
			mu.Lock()
			got := append([]string(nil), (*commands)...)
			mu.Unlock()
			start := slices.Index(got, "Target.detachFromTarget") + 1
			want := []string{
				"Target.attachToTarget",
				"Page.enable",
				"Runtime.enable",
				"DOM.enable",
				"Page.setLifecycleEventsEnabled",
				"Page.getFrameTree",
				"Emulation.setDeviceMetricsOverride",
			}
			if !slices.Equal(got[start:], want) {
				t.Fatalf("retry setup=%v; want %v", got[start:], want)
			}
		})
	}
}

func TestAttachPageDetachFailurePoisonsRuntime(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	r, commands, mu := scriptedRuntime(t, func(method string, params json.RawMessage) (any, bool) {
		switch method {
		case "Target.attachToTarget":
			return map[string]any{"sessionId": "partial"}, true
		case "Page.enable":
			return map[string]any{"code": -1, "message": "setup failed"}, false
		case "Target.detachFromTarget":
			cancel()
			return map[string]any{"code": -1, "message": "detach failed"}, false
		default:
			return standardResponse(method, params)
		}
	})
	p := r.active
	p.sessionID = ""
	r.active = nil
	r.sessions = make(map[string]*pageEvents)
	err := r.attach(ctx, p)
	if !connectionFailure(err) || r.cdp.err() == nil {
		t.Fatalf("uncertain detach left runtime usable: %v", err)
	}
	if p.sessionID != "" || len(r.sessions) != 0 {
		t.Fatal("failed session retained")
	}
	if err := r.attach(context.Background(), p); err == nil {
		t.Fatal("poisoned runtime accepted retry")
	}
	mu.Lock()
	defer mu.Unlock()
	count := 0
	for _, command := range *commands {
		if command == "Target.attachToTarget" {
			count++
		}
	}
	if count != 1 {
		t.Fatalf("attachment generations=%d", count)
	}
}

func TestAttachmentRollbackAfterSetupCancellation(t *testing.T) {
	r, commands, mu := scriptedRuntime(t, standardResponse)
	p := r.active
	r.sessions = map[string]*pageEvents{p.sessionID: p.events}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if err := r.rollbackAttachment(p, ctx.Err()); !errors.Is(err, context.Canceled) {
		t.Fatalf("lost setup error: %v", err)
	}
	if r.cdp.err() != nil {
		t.Fatalf("cleanup reused canceled context: %v", r.cdp.err())
	}
	mu.Lock()
	defer mu.Unlock()
	if !slices.Equal(*commands, []string{"Target.detachFromTarget"}) {
		t.Fatalf("cleanup commands=%v", *commands)
	}
}

func TestPopupsPastTheTabCapStayClosable(t *testing.T) {
	r, _, _ := scriptedRuntime(t, func(method string, params json.RawMessage) (any, bool) {
		if method == "Target.getTargets" {
			targets := []map[string]any{{"targetId": "target", "type": "page"}}
			for i := range 40 {
				targets = append(
					targets,
					map[string]any{"targetId": fmt.Sprintf("popup%d", i), "type": "page"},
				)
			}
			return map[string]any{"targetInfos": targets}, true
		}
		if method == "Target.closeTarget" {
			return map[string]any{"success": true}, true
		}
		return standardResponse(method, params)
	})
	text, err := r.listTabs(t.Context())
	if err != nil {
		t.Fatalf("listing popups past the cap: %v", err)
	}
	if len(r.tabs) != 41 {
		t.Fatalf("tabs=%d: %s", len(r.tabs), text)
	}
	if _, err := r.closeTab(t.Context(), r.tabs[40].id); err != nil {
		t.Fatalf("closing a popup past the cap: %v", err)
	}
	if _, err := r.newTab(t.Context()); err == nil {
		t.Fatal("opened a tab past the cap")
	}
}
