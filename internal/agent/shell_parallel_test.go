package agent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

func shellPoll(id, process string, yield int) llm.ToolCall {
	return llm.ToolCall{ID: id, Name: "shell", Arguments: fmt.Appendf(nil,
		`{"action":"poll","id":%q,"yield_ms":%d}`, process, yield)}
}

type cancelPollHost struct {
	host
	cancel context.CancelFunc
}

func (h *cancelPollHost) Activity(string) { h.cancel() }

func TestCanceledShellPollPersistsConsumedOutputAndKeepsProcess(t *testing.T) {
	shells := shell.New(nil)
	t.Cleanup(shells.Close)
	dir := t.TempDir()
	initial, err := shells.Run(t.Context(), "printf first; sleep 3600", dir, 0)
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	h := &cancelPollHost{cancel: cancel}
	l := &Loop{Tools: tool.New(dir, shells, nil)}
	err = l.call(ctx, h, &turn{}, []llm.ToolCall{shellPoll("poll", initial.ID, 30000)})
	if !errors.Is(err, context.Canceled) || len(h.records) != 1 || h.records[0].Failed {
		t.Fatalf("canceled observation lost: %v, %+v", err, h.records)
	}
	var observed shell.Observation
	if err := json.Unmarshal([]byte(h.records[0].Text), &observed); err != nil {
		t.Fatal(err)
	}
	next, err := shells.Poll(t.Context(), initial.ID, 200*time.Millisecond)
	if err != nil || !next.Running || initial.Output+observed.Output+next.Output != "first" {
		t.Fatalf(
			"cancellation lost output or stopped process: initial=%+v observed=%+v next=%+v error=%v",
			initial,
			observed,
			next,
			err,
		)
	}
}

// BenchmarkShellPolls observes four already-running processes. It excludes
// startup and measures independent waits, not command launch throughput.
func BenchmarkShellPolls(b *testing.B) {
	shells := shell.New(nil)
	b.Cleanup(shells.Close)
	dir := b.TempDir()
	var calls []llm.ToolCall
	for i := range 4 {
		process, err := shells.Run(b.Context(), "sleep 3600", dir, 0)
		if err != nil {
			b.Fatal(err)
		}
		calls = append(calls, shellPoll(fmt.Sprintf("poll%d", i), process.ID, 20))
	}
	l := &Loop{Tools: tool.New(dir, shells, nil)}
	b.ReportAllocs()
	for b.Loop() {
		if err := l.call(b.Context(), &host{}, &turn{}, calls); err != nil {
			b.Fatal(err)
		}
	}
}

func TestShellObservationBatchesRespectProcessCursorsAndEffects(t *testing.T) {
	a, b := shellPoll("a", "sh1", 0), shellPoll("b", "sh2", 0)
	read := llm.ToolCall{ID: "read", Name: "read_file", Arguments: []byte(`{"path":"file"}`)}
	list := llm.ToolCall{ID: "list", Name: "shell", Arguments: []byte(`{"action":"list"}`)}
	run := llm.ToolCall{
		ID:        "run",
		Name:      "shell",
		Arguments: []byte(`{"action":"run","command":"true"}`),
	}
	stop := llm.ToolCall{
		ID:        "stop",
		Name:      "shell",
		Arguments: []byte(`{"action":"stop","id":"sh2"}`),
	}
	invalid := llm.ToolCall{
		ID:        "bad",
		Name:      "shell",
		Arguments: []byte(`{"action":"poll","id":"sh3","unexpected":true}`),
	}
	l := loop(nil)
	for _, test := range []struct {
		name  string
		calls []llm.ToolCall
		want  int
	}{
		{"different processes", []llm.ToolCall{a, b}, 2},
		{"same process", []llm.ToolCall{a, a}, 2},
		{"repeated after read", []llm.ToolCall{a, read, a}, 3},
		{"independent list", []llm.ToolCall{a, list, b}, 3},
		{"run barrier", []llm.ToolCall{a, run, b}, 1},
		{"stop barrier", []llm.ToolCall{a, stop, b}, 1},
		{"invalid barrier", []llm.ToolCall{a, invalid, b}, 1},
	} {
		t.Run(test.name, func(t *testing.T) {
			if n := l.batchLen(test.calls); n != test.want {
				t.Fatalf("batch length = %d, want %d", n, test.want)
			}
		})
	}
}
