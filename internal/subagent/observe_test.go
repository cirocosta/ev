package subagent

import (
	"context"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

func TestObserveDetachAndStop(t *testing.T) {
	for _, machine := range []string{"", "xps"} {
		t.Run(machine, func(t *testing.T) {
			w := newWorld(t)
			call := newCall(t, "async")
			ctx, cancel := context.WithCancel(t.Context())
			done := make(chan tool.Result, 1)
			go func() { done <- w.runner.Observe(ctx, call, tool.SubagentRequest{Task: "block", Machine: machine}) }()
			w.waitStarted(t, "block")
			cancel()
			select {
			case result := <-done:
				if result.Facts.Subagent.Status != "" {
					t.Fatal(result)
				}
			case <-time.After(5 * time.Second):
				t.Fatal("observer did not detach")
			}
			child := event.ChildID(call.Session, call.ID)
			request := tool.SubagentRequest{Session: event.Short(child), Machine: machine}
			other := call
			other.Session = event.NewID()
			denied := w.runner.Stop(
				t.Context(),
				other,
				tool.SubagentRequest{Session: child, Machine: machine},
			)
			if !denied.Failed {
				t.Fatal("foreign parent stopped child", denied)
			}
			stopped := w.runner.Stop(t.Context(), call, request)
			if stopped.Failed {
				t.Fatal(stopped)
			}
			result := w.runner.Observe(t.Context(), call, request)
			if result.Facts.Subagent.Status != event.Interrupted {
				t.Fatal(result)
			}
		})
	}
}

func TestStopBeforeTaskSubmission(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "pending")
	child := event.ChildID(call.Session, call.ID)
	if _, err := w.local(clientID(call)).Create(t.Context(), server.CreateRequest{
		ID:     child,
		Cwd:    call.Dir,
		Parent: &event.Parent{Session: call.Session, Call: call.ID},
	}); err != nil {
		t.Fatal(err)
	}
	result := w.runner.Stop(t.Context(), call, tool.SubagentRequest{Session: child})
	if !result.Failed || !strings.Contains(result.Text,
		"has no running turn; launch may still be pending; wait until it starts and retry stop") {
		t.Fatalf("stop claimed success before task submission: %+v", result)
	}
	if result.Facts == nil || result.Facts.Subagent.Status != "" {
		t.Fatalf("pending launch reported terminal facts: %+v", result)
	}
	// the launch can still submit its task after the stop attempt.
	started := w.runner.Observe(t.Context(), call, tool.SubagentRequest{Task: "pending"})
	if started.Failed || started.Facts.Subagent.Status != event.Done {
		t.Fatal(started)
	}
}

func TestStopCompletedTask(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "finished")
	result := w.runner.Observe(t.Context(), call, tool.SubagentRequest{Task: "finished"})
	if result.Failed {
		t.Fatal(result)
	}
	child := event.ChildID(call.Session, call.ID)
	result = w.runner.Stop(t.Context(), call, tool.SubagentRequest{Session: child})
	if result.Failed || !strings.Contains(result.Text, "already finished") ||
		result.Facts.Subagent.Status != event.Done {
		t.Fatalf("completed task was not a successful no-op: %+v", result)
	}
}

func TestObservePinsOriginalResult(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "original")
	first := w.runner.Observe(t.Context(), call, tool.SubagentRequest{Task: "original"})
	if first.Failed {
		t.Fatal(first)
	}
	child := event.ChildID(call.Session, call.ID)
	c := w.local(clientID(call))
	if err := c.Submit(
		t.Context(),
		child,
		event.Input{ID: event.NewID(), Text: "later", Mode: event.Queue},
	); err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	turns := 0
	_ = c.Follow(ctx, client.FollowOptions{Session: child}, func(e event.Event) error {
		if e.Type == event.TypeTurnEnd {
			turns++
			if turns == 2 {
				return errDone
			}
		}
		return nil
	})
	if turns != 2 {
		t.Fatal("later turn did not end")
	}
	result := w.runner.Observe(t.Context(), call, tool.SubagentRequest{Session: child})
	if result.Failed || !strings.Contains(result.Text, "answer: original") {
		t.Fatal(result)
	}
}

func TestObserveDiscardIsTerminal(t *testing.T) {
	w := &waiter{observe: true, child: event.NewID(), task: "task", target: &target{machine: "mac"}}
	err := w.handle(
		event.Event{
			Type:    event.TypeDiscard,
			Discard: &event.Discard{Input: "task", Reason: "discarded"},
		},
	)
	if err != errDone || w.facts().Subagent.Status != event.Failed {
		t.Fatalf("err=%v facts=%+v", err, w.facts().Subagent)
	}
}

func TestStopDoesNotTakeUserControl(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "takeover")
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan tool.Result, 1)
	go func() { done <- w.runner.Observe(ctx, call, tool.SubagentRequest{Task: "block"}) }()
	w.waitStarted(t, "block")
	cancel()
	<-done
	child := event.ChildID(call.Session, call.ID)
	if err := w.local("user").Claim(t.Context(), child); err != nil {
		t.Fatal(err)
	}
	result := w.runner.Stop(t.Context(), call, tool.SubagentRequest{Session: child})
	if !result.Failed || !strings.Contains(result.Text, "user controls") {
		t.Fatal(result)
	}
}

func TestObserveRetriesAmbiguousAcceptance(t *testing.T) {
	w := newWorld(t)
	original := w.remote.Config.Handler
	var accepted atomic.Int32
	proxy := httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost && strings.HasSuffix(r.URL.Path, "/input") {
			recorded := httptest.NewRecorder()
			original.ServeHTTP(recorded, r)
			if accepted.Add(1) == 1 {
				rw.Header().Set("Content-Type", "application/json")
				rw.WriteHeader(http.StatusServiceUnavailable)
				_, _ = rw.Write([]byte(`{"error":"ambiguous acceptance","code":"unavailable"}`))
				return
			}
			for k, v := range recorded.Header() {
				rw.Header()[k] = v
			}
			rw.WriteHeader(recorded.Code)
			_, _ = rw.Write(recorded.Body.Bytes())
			return
		}
		original.ServeHTTP(rw, r)
	}))
	defer proxy.Close()
	old := w.remote
	w.remote = proxy
	defer func() { w.remote = old }()
	call := newCall(t, "retry")
	request := tool.SubagentRequest{Task: "once", Machine: "xps"}
	first := w.runner.Observe(t.Context(), call, request)
	if !first.Failed || first.Facts.Subagent.Status != "" {
		t.Fatal(first)
	}
	second := w.runner.Observe(t.Context(), call, request)
	if second.Failed || second.Facts.Subagent.Status != event.Done {
		t.Fatal(second)
	}
	count := 0
	for _, e := range events(t, w.xps(t, clientID(call)), event.ChildID(call.Session, call.ID)) {
		if e.Type == event.TypeInput &&
			e.Input.ID == event.TaskInputID(event.ChildID(call.Session, call.ID)) {
			count++
		}
	}
	if count != 1 {
		t.Fatalf("task accepted %d times", count)
	}
}

func TestObserveReplayStopsAtTaskTurn(t *testing.T) {
	w := &waiter{observe: true, target: &target{machine: "mac"}}
	w.view.turn = "original"
	w.view.open.text = "original answer"
	err := w.turnEnd(event.Event{TurnEnd: &event.TurnEnd{ID: "original", Status: event.Done}})
	if err != errDone || w.view.last.text != "original answer" {
		t.Fatalf("err=%v result=%+v", err, w.view.last)
	}
}

func TestObserveDetachWithdrawsApprovalOnly(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "approval")
	call.Permissions = event.Ask
	asked := make(chan struct{})
	withdrawn := make(chan struct{})
	call.Approve = func(ctx context.Context, _ string) (bool, error) {
		close(asked)
		<-ctx.Done()
		close(withdrawn)
		return false, ctx.Err()
	}
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan tool.Result, 1)
	go func() { done <- w.runner.Observe(ctx, call, tool.SubagentRequest{Task: "shell"}) }()
	select {
	case <-asked:
	case <-time.After(5 * time.Second):
		t.Fatal("approval not relayed")
	}
	cancel()
	<-done
	select {
	case <-withdrawn:
	default:
		t.Fatal("approval relay not joined")
	}
	child := event.ChildID(call.Session, call.ID)
	var state event.State
	for _, e := range events(t, w.local(clientID(call)), child) {
		if e.Seq != 0 {
			if err := state.Apply(e); err != nil {
				t.Fatal(err)
			}
		}
	}
	if state.Approval == nil || state.Turn == "" {
		t.Fatal("detachment changed child approval or turn")
	}
	if result := w.runner.Stop(
		t.Context(),
		call,
		tool.SubagentRequest{Session: child},
	); result.Failed {
		t.Fatal(result)
	}
}

func TestObservePermanentTargetErrors(t *testing.T) {
	w := newWorld(t)
	for _, request := range []tool.SubagentRequest{
		{Task: "work", Machine: "missing-machine"},
		{Task: "work", Machine: "xps", Cwd: "relative"},
	} {
		result := w.runner.Observe(t.Context(), newCall(t, "invalid"), request)
		if !result.Failed || result.Facts == nil || result.Facts.Subagent == nil ||
			result.Facts.Subagent.Status != event.Failed {
			t.Fatalf("permanent launch error has no terminal facts: %+v", result)
		}
	}
}

func TestObserveInvalidLocalCwdIsTerminal(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "invalid-cwd")
	result := w.runner.Observe(
		t.Context(),
		call,
		tool.SubagentRequest{Task: "work", Cwd: filepath.Join(t.TempDir(), "missing")},
	)
	if !result.Failed || result.Facts == nil || result.Facts.Subagent == nil ||
		result.Facts.Subagent.Status != event.Failed {
		t.Fatalf("invalid cwd has no terminal facts: %+v", result)
	}
	if result.Facts.Subagent.Child != event.ChildID(call.Session, call.ID) ||
		result.Facts.Subagent.Machine == "" {
		t.Fatalf("missing resolved launch identity: %+v", result.Facts.Subagent)
	}
}

func TestObserveCreateRejections(t *testing.T) {
	for _, tc := range []struct {
		code     string
		status   int
		terminal bool
	}{
		{"invalid", http.StatusBadRequest, true},
		{"forbidden", http.StatusForbidden, true},
		{"unauthorized", http.StatusUnauthorized, true},
		{"unavailable", http.StatusServiceUnavailable, false},
	} {
		t.Run(tc.code, func(t *testing.T) {
			w := newWorld(t)
			original := w.remote.Config.Handler
			proxy := httptest.NewServer(
				http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
					if r.Method == http.MethodPost && r.URL.Path == "/v1/sessions" {
						rw.Header().Set("Content-Type", "application/json")
						rw.WriteHeader(tc.status)
						_, _ = rw.Write([]byte(`{"error":"rejected","code":"` + tc.code + `"}`))
						return
					}
					original.ServeHTTP(rw, r)
				}),
			)
			defer proxy.Close()
			old := w.remote
			w.remote = proxy
			defer func() { w.remote = old }()
			result := w.runner.Observe(
				t.Context(),
				newCall(t, "rejected"),
				tool.SubagentRequest{Task: "work", Machine: "xps"},
			)
			terminal := result.Facts != nil && result.Facts.Subagent != nil &&
				result.Facts.Subagent.Status == event.Failed
			if !result.Failed || terminal != tc.terminal {
				t.Fatalf("terminal=%v: %+v", terminal, result)
			}
		})
	}
}
