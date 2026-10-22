package agent

import (
	"context"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

type steeringHost struct {
	host
	pending atomic.Bool
}

type steeringAfterResult struct{ steeringHost }

func (h *steeringAfterResult) Record(m event.Message) error {
	if err := h.host.Record(m); err != nil {
		return err
	}
	if m.ToolCallID == "first" {
		h.pending.Store(true)
	}
	return nil
}

func TestSteeringPreservesCompletedMutationAndSkipsLaterWork(t *testing.T) {
	dir := t.TempDir()
	l := &Loop{Tools: tool.New(dir, shell.New(nil), nil)}
	h := &steeringAfterResult{}
	if err := l.call(t.Context(), h, &turn{}, []llm.ToolCall{
		{ID: "first", Name: "write_file", Arguments: []byte(`{"path":"first","content":"done"}`)},
		{
			ID:        "second",
			Name:      "write_file",
			Arguments: []byte(`{"path":"second","content":"obsolete"}`),
		},
		{ID: "read", Name: "read_file", Arguments: []byte(`{"path":"first"}`)},
	}); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(filepath.Join(dir, "first")); err != nil || string(data) != "done" {
		t.Fatalf("completed mutation lost: %q, %v", data, err)
	}
	if _, err := os.Stat(filepath.Join(dir, "second")); !os.IsNotExist(err) {
		t.Fatalf("later mutation executed: %v", err)
	}
	for i, m := range h.records {
		if m.Skipped != (i > 0) || m.Failed || (m.Run == nil) != (i > 0) {
			t.Fatalf("result %d misreported execution: %+v", i, m)
		}
	}
}

func (h *steeringHost) PendingSteer() bool { return h.pending.Load() }

func (h *steeringHost) Steer() (bool, error) {
	if !h.pending.Swap(false) {
		return false, nil
	}
	h.messages = append(h.messages, llm.Message{Role: llm.User, Text: "change course"})
	return true, nil
}

func TestSteeringStopsReadRefillsAndClosesRemainingCalls(t *testing.T) {
	const count = 12
	started := make(chan struct{}, count)
	release := make(chan struct{})
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, ToolCalls: machineCalls(count)},
			}, nil
		},
		text("changed course"),
	}}
	l := withFakes(p, fakeSubagents{machines: func(ctx context.Context) string {
		started <- struct{}{}
		select {
		case <-release:
		case <-ctx.Done():
		}
		return tool.CallFrom(ctx).ID
	}})
	h := &steeringHost{}
	done := make(chan error, 1)
	go func() { _, err := l.Run(t.Context(), h); done <- err }()
	for range maxParallelReads {
		<-started
	}
	h.pending.Store(true)
	close(release)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if len(started) != 0 {
		t.Fatalf("started %d extra reads after steering", len(started))
	}
	if len(h.records) != count+2 {
		t.Fatalf("records = %d, want %d", len(h.records), count+2)
	}
	for i, m := range h.records[1 : count+1] {
		if m.ToolCallID != machineCalls(count)[i].ID || m.Skipped != (i >= maxParallelReads) {
			t.Fatalf("result %d = %+v", i, m)
		}
	}
	request := p.requests[1]
	if len(request.Messages) != count+2 || request.Messages[count+1].Text != "change course" {
		t.Fatalf("steering crossed unresolved calls: %+v", request.Messages)
	}
}
