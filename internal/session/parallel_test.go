package session

import (
	"context"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestParallelReadBatchRecoveryKeepsCompletedResults(t *testing.T) {
	h := newHarness(t)
	id := event.NewID()
	facts := &event.Facts{Read: &event.ReadFacts{
		Path: filepath.Join(h.dir, "first.txt"), Start: 1, End: 1, Total: 1,
	}}
	writeLog(t, filepath.Join(h.manager.deps.Dir, id+".jsonl"),
		event.Event{Type: event.TypeSession, Session: &event.Session{ID: id, Cwd: h.dir}},
		event.Event{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "t1"}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{
			Role: llm.Assistant, ToolCalls: []llm.ToolCall{
				{ID: "read1", Name: "read_file", Arguments: []byte(`{"path":"first.txt"}`)},
				{ID: "read2", Name: "read_file", Arguments: []byte(`{"path":"second.txt"}`)},
				{ID: "read3", Name: "glob_files", Arguments: []byte(`{"pattern":"*.go"}`)},
			},
		}}},
		event.Event{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{
				Role:       llm.Tool,
				ToolCallID: "read1",
				Text:       "1: completed",
			},
			Facts: facts,
		}},
	)
	s, err := h.manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	assertRecoveredReadBatch(t, s.snapshot(), facts)
	seq := s.snapshot().LastSeq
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
	assertRecoveredReadBatch(t, s.snapshot(), facts)
	if got := s.snapshot().LastSeq; got != seq {
		t.Fatalf("reload appended events: seq %d, want %d", got, seq)
	}
}

func assertRecoveredReadBatch(t *testing.T, state event.State, facts *event.Facts) {
	t.Helper()
	if state.Turn != "" || len(state.OpenCalls()) != 0 {
		t.Fatalf("recovered turn %q, open calls %v", state.Turn, state.OpenCalls())
	}
	var results []event.Message
	for _, message := range state.Messages {
		if message.Role == llm.Tool {
			results = append(results, message)
		}
	}
	if len(results) != 3 {
		t.Fatalf("tool results = %+v, want exactly three", results)
	}
	if got := results[0]; got.ToolCallID != "read1" || got.Text != "1: completed" ||
		got.Failed || !reflect.DeepEqual(got.Facts, facts) {
		t.Fatalf("completed result changed: %+v", got)
	}
	for i, id := range []string{"read2", "read3"} {
		got := results[i+1]
		if got.ToolCallID != id || !got.Failed || got.Facts != nil ||
			!strings.Contains(got.Text, "server restarted") {
			t.Fatalf("missing result %s = %+v", id, got)
		}
	}
}

func TestParallelReadBatchInterruptWithdrawsWriteApproval(t *testing.T) {
	h := newHarness(t, func(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
			{ID: "read1", Name: "read_file", Arguments: []byte(`{"path":"first.txt"}`)},
			{ID: "read2", Name: "read_file", Arguments: []byte(`{"path":"second.txt"}`)},
			{
				ID:        "write",
				Name:      "write_file",
				Arguments: []byte(`{"path":"written.txt","content":"unexpected"}`),
			},
			{ID: "later", Name: "read_file", Arguments: []byte(`{"path":"later.txt"}`)},
		}}}, nil
	})
	for _, name := range []string{"first.txt", "second.txt", "later.txt"} {
		if err := os.WriteFile(filepath.Join(h.dir, name), []byte(name), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "read, write, then read")
	approval := await(t, sub, event.TypeApproval).Approval
	if approval.CallID != "write" {
		t.Fatalf("approval = %+v", approval)
	}
	if err := s.Interrupt("a", s.snapshot().Turn); err != nil {
		t.Fatal(err)
	}
	decision := await(t, sub, event.TypeDecision).Decision
	if decision.Approval != approval.ID || decision.Approved || decision.Reason != "withdrawn" {
		t.Fatalf("decision = %+v", decision)
	}
	if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Interrupted {
		t.Fatalf("turn end = %+v", end.TurnEnd)
	}
	state := s.snapshot()
	if state.Approval != nil || len(state.OpenCalls()) != 0 {
		t.Fatalf("pending approval %v, open calls %v", state.Approval, state.OpenCalls())
	}
	if _, err := os.Stat(filepath.Join(h.dir, "written.txt")); !os.IsNotExist(err) {
		t.Fatalf("unapproved write: stat = %v", err)
	}
	assertInterruptedReadBatch(t, state)
}

func assertInterruptedReadBatch(t *testing.T, state event.State) {
	t.Helper()
	var ids []string
	for _, message := range state.Messages {
		if message.Role != llm.Tool {
			continue
		}
		ids = append(ids, message.ToolCallID)
		switch message.ToolCallID {
		case "read1", "read2":
			if message.Failed || message.Facts == nil || message.Facts.Read == nil {
				t.Fatalf("completed read lost: %+v", message)
			}
		case "write", "later":
			if !message.Failed || message.Facts != nil ||
				!strings.Contains(message.Text, "interrupted") {
				t.Fatalf("canceled call executed: %+v", message)
			}
		}
	}
	if want := []string{"read1", "read2", "write", "later"}; !reflect.DeepEqual(ids, want) {
		t.Fatalf("result order = %v, want %v", ids, want)
	}
}
