package browser

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"sync"
	"testing"
	"time"
)

func TestCleanupFailurePreventsNewGeneration(t *testing.T) {
	b := &Browser{runtime: &runtime{cleanupErr: errors.New("owned resources remain")}}
	if err := b.retire(); err == nil {
		t.Fatal("cleanup uncertainty hidden")
	}
	if err := b.ensure(
		t.Context(),
		t.TempDir(),
		nil,
		"open",
	); err == nil ||
		!strings.Contains(err.Error(), "cleanup") {
		t.Fatalf("new runtime allowed: %v", err)
	}
}

func TestFailedStartupKeepsUncertainOwner(t *testing.T) {
	cleanup := errors.New("owned resources remain")
	r := &runtime{cleanupErr: cleanup}
	owner, err := r.startupFailed(context.Canceled)
	if owner != r || !errors.Is(err, cleanup) || !errors.Is(err, context.Canceled) {
		t.Fatalf("startup lost ownership: %p, %v", owner, err)
	}
	if owner, err := new(
		runtime,
	).startupFailed(context.Canceled); owner != nil ||
		!errors.Is(err, context.Canceled) {
		t.Fatalf("clean startup retained: %p, %v", owner, err)
	}
}

func TestQueuedCancellationDoesNotRetireActiveBrowser(t *testing.T) {
	r := &runtime{}
	b := &Browser{runtime: r, gate: make(chan struct{}, 1)}
	b.gate <- struct{}{}
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	if _, err := b.Run(
		ctx,
		t.TempDir(),
		nil,
		Request{Action: "close"},
	); !errors.Is(
		err,
		context.Canceled,
	) {
		t.Fatal(err)
	}
	if b.runtime != r {
		t.Fatal("queued call retired active browser")
	}
	<-b.gate
}

func scriptedRuntime(
	t *testing.T,
	respond func(string, json.RawMessage) (any, bool),
) (*runtime, *[]string, *sync.Mutex) {
	t.Helper()
	conn, read, write := pipeCDP(t)
	p := &page{
		id:        "tab1",
		targetID:  "target",
		sessionID: "session",
		refs:      make(map[string]nodeRef),
		events:    newPageEvents(),
	}
	r := &runtime{cdp: conn, active: p, tabs: []*page{p}, nextRef: new(uint64)}
	commands := new([]string)
	mu := new(sync.Mutex)
	go func() {
		reader := bufio.NewReader(read)
		for {
			wire, err := reader.ReadBytes(0)
			if err != nil {
				return
			}
			var q struct {
				ID     uint64
				Method string
				Params json.RawMessage
			}
			if json.Unmarshal(wire[:len(wire)-1], &q) != nil {
				return
			}
			mu.Lock()
			*commands = append(*commands, q.Method)
			mu.Unlock()
			result, ok := respond(q.Method, q.Params)
			key := "result"
			if !ok {
				key = "error"
			}
			data, _ := json.Marshal(map[string]any{"id": q.ID, key: result})
			if _, err = write.Write(append(data, 0)); err != nil {
				return
			}
		}
	}()
	return r, commands, mu
}

func standardResponse(method string, _ json.RawMessage) (any, bool) {
	switch method {
	case "DOM.getDocument":
		return map[string]any{"root": map[string]any{"nodeId": 1}}, true
	case "DOM.querySelector":
		return map[string]any{"nodeId": 2}, true
	case "DOM.describeNode":
		return map[string]any{"node": map[string]any{"backendNodeId": 3}}, true
	case "DOM.resolveNode":
		return map[string]any{"object": map[string]any{"objectId": "element"}}, true
	case "Runtime.evaluate":
		return map[string]any{"result": map[string]any{"objectId": "global"}}, true
	case "Runtime.callFunctionOn":
		return map[string]any{"result": map[string]any{"value": true}}, true
	default:
		return map[string]any{}, true
	}
}

func TestSuccessfulMutationSurvivesObservationFailure(t *testing.T) {
	r, commands, mu := scriptedRuntime(t, func(method string, params json.RawMessage) (any, bool) {
		if method == "Accessibility.getFullAXTree" {
			return map[string]any{"code": -1, "message": "page changed"}, false
		}
		if method == "Runtime.callFunctionOn" {
			var p struct {
				Function string `json:"functionDeclaration"`
			}
			_ = json.Unmarshal(params, &p)
			if strings.Contains(p.Function, "elementFromPoint") {
				return map[string]any{
					"result": map[string]any{"value": map[string]any{"x": 10, "y": 20}},
				}, true
			}
		}
		return standardResponse(method, params)
	})
	b := &Browser{runtime: r}
	o, err := b.Run(t.Context(), t.TempDir(), nil, Request{Action: "click", Selector: "#submit"})
	if err != nil || !strings.HasPrefix(o.Text, "Action completed") ||
		!strings.Contains(o.Text, "Do not repeat") {
		t.Fatalf("result=%q, %v", o.Text, err)
	}
	if _, err := b.Run(t.Context(), t.TempDir(), nil, Request{Action: "console"}); err != nil {
		t.Fatal(err)
	}
	mu.Lock()
	defer mu.Unlock()
	count := 0
	for _, method := range *commands {
		if method == "Input.dispatchMouseEvent" {
			count++
		}
	}
	if count != 3 {
		t.Fatalf("mutation repeated: %v", *commands)
	}
}

func TestCompletedFollowupFailureKeepsOutcomeAndWarning(t *testing.T) {
	for _, cause := range []error{context.Canceled, transportError{fmt.Errorf("lost response")}} {
		b := &Browser{runtime: &runtime{}}
		text := completedWarning(b.followupFailure(cause)) + strings.Repeat("x", maxObservation)
		text = bounded(text)
		if !strings.HasPrefix(text, "Action completed") ||
			!strings.Contains(text, "Do not repeat") ||
			strings.Contains(text, "outcome is unknown") {
			t.Fatal(text)
		}
		if b.runtime != nil {
			t.Fatal("interrupted runtime retained")
		}
	}
}

func TestCompletedWarningIsBoundedEvenForLargeErrors(t *testing.T) {
	text := completedWarning(errors.New(strings.Repeat("large page error ", maxObservation)))
	if len(text) > maxObservation || !strings.HasPrefix(text, "Action completed") ||
		!strings.Contains(text, "Do not repeat") {
		t.Fatalf("warning: %d bytes, %.150s", len(text), text)
	}
}

func TestSlowPageDoesNotRetireBrowser(t *testing.T) {
	r, _, _ := scriptedRuntime(t, standardResponse)
	b := &Browser{runtime: r}
	ctx, cancel := context.WithTimeout(t.Context(), 50*time.Millisecond)
	defer cancel()
	// the reload is sent, but the page never reports a new document.
	o, err := b.perform(ctx, Request{Action: "reload"})
	if err != nil || !strings.Contains(o.Text, "Action completed") {
		t.Fatalf("slow page: %q %v", o.Text, err)
	}
	if b.runtime == nil {
		t.Fatal("a slow page retired a healthy browser")
	}
}

func TestPopupDialogsAreDismissedBeforeAttach(t *testing.T) {
	r, commands, mu := scriptedRuntime(t, standardResponse)
	r.sessions = map[string]*pageEvents{}
	r.guards = map[string]bool{}
	r.control = make(chan cdpEvent, 4)
	r.handleEvent(cdpEvent{
		Method: "Target.attachedToTarget",
		Params: json.RawMessage(`{"sessionId":"popup","waitingForDebugger":true}`),
	})
	r.handleEvent(
		cdpEvent{
			Method:    "Page.javascriptDialogOpening",
			SessionID: "popup",
			Params:    json.RawMessage(`{"type":"alert"}`),
		},
	)
	r.handleEvent(
		cdpEvent{
			Method:    "Page.javascriptDialogOpening",
			SessionID: "unknown",
			Params:    json.RawMessage(`{"type":"alert"}`),
		},
	)
	if len(r.control) != 2 {
		t.Fatalf("queued %d control events", len(r.control))
	}
	for len(r.control) > 0 {
		r.runControl(<-r.control)
	}
	mu.Lock()
	got := strings.Join(*commands, " ")
	mu.Unlock()
	if got != "Page.enable Runtime.runIfWaitingForDebugger Page.handleJavaScriptDialog" {
		t.Fatalf("commands: %s", got)
	}
	r.handleEvent(
		cdpEvent{
			Method: "Target.detachedFromTarget",
			Params: json.RawMessage(`{"sessionId":"popup"}`),
		},
	)
	if len(r.guards) != 0 {
		t.Fatal("detached page kept its guard")
	}
}
