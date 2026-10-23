package session

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

type sparseCancelDelegate struct {
	shellStarted <-chan struct{}
	session      *Session
}

func (d *sparseCancelDelegate) Machines(ctx context.Context, _ tool.Call) (string, error) {
	select {
	case <-d.shellStarted:
		if err := d.session.Interrupt("a", d.session.snapshot().Turn); err != nil {
			return "", err
		}
		return "completed tail survives cancellation", nil
	case <-ctx.Done():
		return "", ctx.Err()
	}
}

func (*sparseCancelDelegate) Observe(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{Failed: true, Text: "unexpected child observation"}
}

func (*sparseCancelDelegate) Stop(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{Failed: true, Text: "unexpected child stop"}
}

func TestSparseReadCancellationPersistsTailAcrossReload(t *testing.T) {
	shellStarted := make(chan struct{})
	transport := &sparseCancelDelegate{shellStarted: shellStarted}
	var processID string
	h := newHarnessWith(
		t,
		transport,
		func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
			poll := fmt.Appendf(nil, `{"action":"poll","id":%q,"yield_ms":30000}`, processID)
			return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
				{ID: "first", Name: "shell", Arguments: poll},
				{ID: "blocked", Name: "shell", Arguments: poll},
				{ID: "tail", Name: tool.MachinesTool, Arguments: []byte(`{}`)},
			}}}, nil
		},
	)
	s := h.create(event.FullAccess)
	transport.session = s
	process, err := s.shells.Run(t.Context(), "sleep 3600", h.dir, 0)
	if err != nil {
		t.Fatal(err)
	}
	processID = process.ID
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "observe the processes")
	awaitSparseShellStart(t, sub)
	close(shellStarted)
	if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Interrupted {
		t.Fatalf("turn end = %+v", end.TurnEnd)
	}
	before := assertSparseCancellation(t, s.snapshot())
	seq := s.snapshot().LastSeq
	id := s.snapshot().Session.ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	reloaded, err := NewManager(*h.manager.deps)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = reloaded.Shutdown() })
	s, err = reloaded.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	after := assertSparseCancellation(t, s.snapshot())
	if !bytes.Equal(before, after) || s.snapshot().LastSeq != seq {
		t.Fatalf("reload changed results or appended events: before=%s after=%s", before, after)
	}
}

func awaitSparseShellStart(t *testing.T, sub *Subscription) {
	t.Helper()
	timer := time.NewTimer(5 * time.Second)
	defer timer.Stop()
	for {
		select {
		case e, ok := <-sub.C:
			if !ok {
				t.Fatal("subscription closed before shell observation started")
			}
			if sparseShellStarted(e) {
				return
			}
		case <-timer.C:
			t.Fatal("shell observation did not start")
		}
	}
}

func sparseShellStarted(e event.Event) bool {
	return e.Type == event.TypeStatus && e.Status != nil && e.Status.Activity == "running shell"
}

func assertSparseCancellation(t *testing.T, state event.State) []byte {
	t.Helper()
	if state.Turn != "" || len(state.OpenCalls()) != 0 {
		t.Fatalf("unfinished turn %q or calls %v", state.Turn, state.OpenCalls())
	}
	var results []event.Message
	for _, message := range state.Messages {
		if message.Role == llm.Tool {
			results = append(results, message)
		}
	}
	if len(results) != 3 {
		t.Fatalf("results = %+v, want exactly three", results)
	}
	assertSparseResultOrder(t, results)
	assertSparseStartedResults(t, results[0], results[2])
	assertSparseUnstartedResult(t, results[1])
	data, err := json.Marshal(results)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func assertSparseStartedResults(t *testing.T, first, tail event.Message) {
	t.Helper()
	if first.Failed || first.Run == nil || first.Facts == nil || first.Facts.Shell == nil {
		t.Fatalf("started shell observation lost: %+v", first)
	}
	if tail.Failed || tail.Run == nil || tail.Text != "completed tail survives cancellation" {
		t.Fatalf("completed tail lost: %+v", tail)
	}
}

func assertSparseUnstartedResult(t *testing.T, blocked event.Message) {
	t.Helper()
	if !blocked.Failed || blocked.Skipped || blocked.Run != nil || blocked.Facts != nil {
		t.Fatalf("unstarted same-process observation misreported: %+v", blocked)
	}
}

func assertSparseResultOrder(t *testing.T, results []event.Message) {
	t.Helper()
	for index, id := range []string{"first", "blocked", "tail"} {
		if results[index].ToolCallID != id {
			t.Fatalf("result %d ID = %q, want %q", index, results[index].ToolCallID, id)
		}
	}
}
