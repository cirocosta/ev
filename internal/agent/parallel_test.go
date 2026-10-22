package agent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

func TestReadOnlyCallsOverlapAndRecordInOrder(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	started := make(chan string, 2)
	firstDone := make(chan struct{})
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.MachinesTool, tool.MachinesTool), text("done"),
	}}
	l := withFakes(provider, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		started <- id
		if id == "c0" {
			select {
			case <-firstDone:
			case <-ctx.Done():
			}
		} else {
			close(firstDone)
		}
		return id
	}})
	h := &host{}
	if _, err := l.Run(ctx, h); err != nil {
		t.Fatalf("read-only calls did not overlap: %v", err)
	}
	if len(started) != 2 {
		t.Fatalf("started %d calls, want 2", len(started))
	}
	if got, want := results(h), []string{"c0:c0", "c1:c1"}; !slices.Equal(got, want) {
		t.Fatalf("results = %q, want %q", got, want)
	}
}

func TestCanceledBatchDoesNotDispatchTools(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	cancel()
	var ran atomic.Int32
	l := withFakes(nil, fakeSubagents{machines: func(context.Context) string {
		ran.Add(1)
		return "unexpected"
	}})
	outcomes := l.batch(ctx, &host{}, []llm.ToolCall{
		{ID: "c0", Name: tool.MachinesTool, Arguments: []byte(`{}`)},
	})
	if ran.Load() != 0 || !errors.Is(outcomes[0].err, context.Canceled) {
		t.Fatalf("dispatched %d calls, outcome = %+v", ran.Load(), outcomes[0])
	}
}

func TestReadBatchesAreBoundedWithoutDroppingCalls(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	const count = 10
	started := make(chan string, count)
	release := make(chan struct{})
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(slices.Repeat([]string{tool.MachinesTool}, count)...), text("done"),
	}}
	l := withFakes(provider, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		started <- id
		select {
		case <-release:
		case <-ctx.Done():
		}
		return id
	}})
	h := &host{}
	done := make(chan error, 1)
	go func() { _, err := l.Run(ctx, h); done <- err }()
	for remaining := count; remaining > 0; {
		n := min(remaining, maxParallelReads)
		for range n {
			select {
			case <-started:
			case <-ctx.Done():
				t.Fatal("read batch never started")
			}
		}
		select {
		case id := <-started:
			t.Fatalf("call %s exceeded the read concurrency limit", id)
		default:
		}
		for range n {
			release <- struct{}{}
		}
		remaining -= n
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	got := results(h)
	if len(got) != count {
		t.Fatalf("got %d results, want %d", len(got), count)
	}
	for i, result := range got {
		want := fmt.Sprintf("c%d:c%d", i, i)
		if i == nudgeAfter-1 {
			want += planReminder
		}
		if result != want {
			t.Errorf("result %d = %q, want %q", i, result, want)
		}
	}
}

func TestCancelReadBatchDrainsResultsAndStopsQueuedCalls(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	started := make(chan struct{}, maxParallelReads)
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(slices.Repeat([]string{tool.MachinesTool}, maxParallelReads+2)...),
	}}
	var ran atomic.Int32
	l := withFakes(provider, fakeSubagents{machines: func(ctx context.Context) string {
		ran.Add(1)
		started <- struct{}{}
		<-ctx.Done()
		return "settled"
	}})
	go func() {
		for range maxParallelReads {
			select {
			case <-started:
			case <-ctx.Done():
				return
			}
		}
		cancel()
	}()
	h := &host{}
	if _, err := l.Run(ctx, h); !errors.Is(err, context.Canceled) {
		t.Fatalf("err = %v", err)
	}
	if ran.Load() != maxParallelReads || len(results(h)) != maxParallelReads {
		t.Fatalf("ran %d calls, recorded %d results", ran.Load(), len(results(h)))
	}
	for _, r := range h.records[1:] {
		if r.Text != "settled" || r.Run == nil {
			t.Errorf("arrived result lost: %+v", r)
		}
	}
}

func TestReadBatchPanicDoesNotLoseSiblingResults(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.MachinesTool, tool.MachinesTool), text("done"),
	}}
	l := withFakes(provider, fakeSubagents{machines: func(ctx context.Context) string {
		if tool.CallFrom(ctx).ID == "c0" {
			panic("read failed")
		}
		return "ok"
	}})
	h := &host{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if !h.records[1].Failed || !strings.Contains(h.records[1].Text, "read failed") ||
		h.records[2].Failed || h.records[2].Text != "ok" {
		t.Fatalf("results = %+v", h.records[1:3])
	}
}

func TestSerialCallsSplitReadBatches(t *testing.T) {
	l := withFakes(nil, idle)
	for _, barrier := range []string{
		"write_file", "edit_file", "shell", "browser", tool.PlanTool,
		tool.MemoryTool, tool.AskTool, "mcp_search", "mcp_select_tool", "mcp_fixture", "unknown",
		tool.SubagentTool,
	} {
		t.Run(barrier, func(t *testing.T) {
			cs := []llm.ToolCall{
				{Name: "read_file"},
				{Name: "grep_files"},
				{Name: barrier},
				{Name: "glob_files"},
				{Name: "read_file"},
			}
			if n := l.batchLen(cs); n != 2 {
				t.Fatalf("first batch = %d, want 2", n)
			}
			if n := l.batchLen(cs[2:]); n != 1 {
				t.Fatalf("barrier batch = %d, want 1", n)
			}
			if n := l.batchLen(cs[3:]); n != 2 {
				t.Fatalf("last batch = %d, want 2", n)
			}
		})
	}
}

func toolCalls(cs ...llm.ToolCall) func(llm.Request) (llm.Response, error) {
	return func(llm.Request) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: cs}}, nil
	}
}

func TestReadWriteReadBarriersPreserveFactsAndModelHistory(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "a.txt"), []byte("old\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	cs := []llm.ToolCall{
		{ID: "read-before", Name: "read_file", Arguments: []byte(`{"path":"a.txt"}`)},
		{ID: "search-before", Name: "grep_files", Arguments: []byte(`{"query":"old"}`)},
		{ID: "glob", Name: "glob_files", Arguments: []byte(`{"pattern":"*.txt"}`)},
		{ID: "missing", Name: "read_file", Arguments: []byte(`{"path":"missing.txt"}`)},
		{ID: "write", Name: "write_file", Arguments: []byte(`{"path":"a.txt","content":"new\n"}`)},
		{ID: "read-after", Name: "read_file", Arguments: []byte(`{"path":"a.txt"}`)},
		{ID: "search-after", Name: "grep_files", Arguments: []byte(`{"query":"new"}`)},
	}
	provider := &scripted{
		answers: []func(llm.Request) (llm.Response, error){toolCalls(cs...), text("done")},
	}
	l := loop(provider)
	shells := shell.New(nil)
	t.Cleanup(shells.Close)
	l.Tools = tool.New(dir, shells, nil)
	h := &host{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	want := []string{"1: old\n", "a.txt:1: old", "a.txt", "", "", "1: new\n", "a.txt:1: new"}
	for i, c := range cs {
		r := h.records[i+1]
		if r.ToolCallID != c.ID || r.Run == nil || (want[i] != "" && r.Text != want[i]) {
			t.Errorf("result for %s = %+v", c.ID, r)
		}
		m := provider.requests[1].Messages[i+1]
		if m.Role != llm.Tool || m.ToolCallID != c.ID || m.Text != r.Text {
			t.Errorf("next model request lost result %s: %+v", c.ID, m)
		}
	}
	if h.records[1].Facts.Read.Path != filepath.Join(dir, "a.txt") ||
		h.records[2].Facts.Search.Matches != 1 || !h.records[4].Failed ||
		h.records[5].Facts.Edit.Before != "old\n" || h.records[6].Facts.Read.Start != 1 ||
		h.records[7].Facts.Search.Matches != 1 {
		t.Fatalf("facts or failed read lost: %+v", h.records)
	}
	// every invocation after the write starts after the write completed.
	write := h.records[5].Run
	for _, r := range h.records[6:8] {
		if r.Run.Start.Before(write.Start.Add(time.Duration(write.DurationMS) * time.Millisecond)) {
			t.Errorf("%s crossed the write barrier", r.ToolCallID)
		}
	}
}

type readBarrierHost struct {
	host
	approve func(context.Context) (bool, error)
}

func (h *readBarrierHost) Approve(ctx context.Context, _ llm.ToolCall, _ string) (bool, error) {
	return h.approve(ctx)
}

func TestReadWriteBarrierHonorsDenialAndCancellation(t *testing.T) {
	for _, cancelApproval := range []bool{false, true} {
		t.Run(fmt.Sprintf("cancel=%v", cancelApproval), func(t *testing.T) {
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			path := filepath.Join(t.TempDir(), "must-not-exist")
			arguments, err := json.Marshal(map[string]string{"path": path, "content": "bad"})
			if err != nil {
				t.Fatal(err)
			}
			cs := []llm.ToolCall{
				{ID: "before-1", Name: tool.MachinesTool},
				{ID: "before-2", Name: tool.MachinesTool},
				{ID: "write", Name: "write_file", Arguments: arguments},
				{ID: "after", Name: tool.MachinesTool},
			}
			provider := &scripted{
				answers: []func(llm.Request) (llm.Response, error){toolCalls(cs...), text("done")},
			}
			var ran atomic.Int32
			l := withFakes(provider, fakeSubagents{machines: func(context.Context) string {
				ran.Add(1)
				return "ok"
			}})
			h := &readBarrierHost{}
			h.approve = func(ctx context.Context) (bool, error) {
				if ran.Load() != 2 || len(results(&h.host)) != 2 {
					t.Error("approval crossed an unfinished or unrecorded read batch")
				}
				if cancelApproval {
					cancel()
					return false, ctx.Err()
				}
				return false, nil
			}
			_, err = l.Run(ctx, h)
			if cancelApproval {
				if !errors.Is(err, context.Canceled) || ran.Load() != 2 ||
					len(results(&h.host)) != 2 {
					t.Fatalf(
						"canceled barrier: ran %d, results %v, err %v",
						ran.Load(),
						results(&h.host),
						err,
					)
				}
			} else if err != nil || ran.Load() != 3 || !h.records[3].Failed ||
				!strings.Contains(h.records[3].Text, "denied") {
				t.Fatalf(
					"denied barrier: ran %d, results %v, err %v",
					ran.Load(),
					results(&h.host),
					err,
				)
			}
			if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
				t.Fatalf("unapproved write ran: %v", err)
			}
		})
	}
}

func TestCanceledApprovalDoesNotDispatch(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	path := filepath.Join(t.TempDir(), "must-not-exist")
	arguments, err := json.Marshal(map[string]string{"path": path, "content": "bad"})
	if err != nil {
		t.Fatal(err)
	}
	h := &readBarrierHost{approve: func(context.Context) (bool, error) {
		// a decision and cancellation can become ready at the same time.
		cancel()
		return true, nil
	}}
	l := loop(nil)
	outcomes := l.batch(
		ctx,
		h,
		[]llm.ToolCall{{ID: "write", Name: "write_file", Arguments: arguments}},
	)
	if !errors.Is(outcomes[0].err, context.Canceled) {
		t.Errorf("canceled approval outcome = %+v", outcomes[0])
	}
	if _, err := os.Stat(path); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("write ran after cancellation: %v", err)
	}
}
