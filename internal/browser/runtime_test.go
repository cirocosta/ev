package browser

import (
	"encoding/json"
	"strings"
	"testing"
)

func TestEventsTrackOnlyMainDocumentAndKeepSameDocumentRefs(t *testing.T) {
	state := newPageEvents()
	r := &runtime{sessions: map[string]*pageEvents{"s": state}}
	p := &page{events: state, refs: map[string]nodeRef{"e1": {backend: 9, document: 1}}}
	send := func(method, params string) {
		r.handleEvent(cdpEvent{Method: method, SessionID: "s", Params: json.RawMessage(params)})
	}
	send(
		"Page.frameNavigated",
		`{"frame":{"id":"root","url":"http://localhost","loaderId":"load1"}}`,
	)
	version := p.document()
	send("Page.frameNavigated", `{"frame":{"id":"child","parentId":"root","loaderId":"load2"}}`)
	if p.document() != version {
		t.Fatal("child navigation invalidated main document")
	}
	send("Page.navigatedWithinDocument", `{"frameId":"root","url":"http://localhost/#hash"}`)
	if p.document() != version || p.url() != "http://localhost/#hash" {
		t.Fatalf("same-document identity lost: %d %s", p.document(), p.url())
	}
	send("Page.lifecycleEvent", `{"frameId":"root","loaderId":"load1","name":"DOMContentLoaded"}`)
	if state.loading || !state.loaded["load1"] {
		t.Fatal("readiness event lost")
	}
}

func TestDiagnosticRingIsBounded(t *testing.T) {
	s := newPageEvents()
	r := &runtime{sessions: map[string]*pageEvents{"s": s}}
	for range 1000 {
		data, _ := json.Marshal(
			map[string]any{
				"type": "error",
				"args": []any{map[string]any{"value": strings.Repeat("x", 3000)}},
			},
		)
		r.handleEvent(cdpEvent{Method: "Runtime.consoleAPICalled", SessionID: "s", Params: data})
	}
	if len(s.console) != 128 || len(s.errors) != 128 {
		t.Fatalf("unbounded diagnostics: %d %d", len(s.console), len(s.errors))
	}
	for _, line := range s.console {
		if len(line) > 2100 {
			t.Fatalf("unbounded line: %d", len(line))
		}
	}
}

func TestRefResolutionRejectsOtherTabAndDocument(t *testing.T) {
	r := new(runtime)
	p := &page{events: newPageEvents(), refs: map[string]nodeRef{"e1": {backend: 1, document: 0}}}
	for _, selector := range []string{"@e1", "@e2", "@", "@@e1"} {
		if _, err := r.selectorBackend(t.Context(), p, selector, p.document()); err == nil {
			t.Fatalf("accepted stale/foreign ref %s", selector)
		}
	}
}

func TestDialogQueueOverflowRetiresConnection(t *testing.T) {
	conn, _, _ := pipeCDP(t)
	r := &runtime{cdp: conn, dialogs: make(chan cdpEvent, 1)}
	state := newPageEvents()
	r.dialogOpened(state, cdpEvent{SessionID: "page"})
	r.dialogOpened(state, cdpEvent{SessionID: "page"})
	if conn.err() == nil {
		t.Fatal("control event dropped without retiring blocked browser")
	}
}
