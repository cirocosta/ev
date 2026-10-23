package agent

import (
	"context"
	"errors"
	"fmt"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

func laneProcess(t *testing.T, shells *shell.Manager) string {
	t.Helper()
	p, err := shells.Run(t.Context(), "sleep 3600", t.TempDir(), 0)
	if err != nil {
		t.Fatal(err)
	}
	return p.ID
}

func TestReadLanesStartIndependentWorkPastRepeatedPoll(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	shells := shell.New(nil)
	t.Cleanup(shells.Close)
	a, b := laneProcess(t, shells), laneProcess(t, shells)
	independent := false
	l := &Loop{
		Tools: tool.New(
			t.TempDir(),
			shells,
			fakeSubagents{machines: func(ctx context.Context) string {
				independent = true
				_, _ = shells.Stop(ctx, b, true)
				return "released unrelated process"
			}},
		),
	}
	var recorded time.Time
	h := &recordingHost{record: func(m event.Message) error {
		if m.ToolCallID == "a1" {
			recorded = time.Now()
		}
		return nil
	}}
	calls := []llm.ToolCall{
		shellPoll("a1", a, 0), shellPoll("b", b, 30000), shellPoll("a2", a, 0),
		{ID: "independent", Name: tool.MachinesTool},
	}
	if err := l.call(ctx, h, &turn{}, calls); err != nil {
		t.Fatalf("unrelated read could not pass repeated poll: %v", err)
	}
	if !independent || len(h.records) != len(calls) {
		t.Fatalf("results = %+v", h.records)
	}
	for i, m := range h.records {
		if m.ToolCallID != calls[i].ID || m.Run == nil {
			t.Fatalf("result %d = %+v", i, m)
		}
	}
	if h.records[2].Run.Start.Before(recorded) {
		t.Fatal("second poll started before first observation recorded")
	}
}

type laneStopHost struct {
	steeringHost
	started chan struct{}
	starts  atomic.Int32
}

func (h *laneStopHost) Activity(text string) {
	if text == "running shell" && h.starts.Add(1) == 1 {
		close(h.started)
	}
}

func TestReadLanesCloseUndispatchedHolesBeforeCompletedTail(t *testing.T) {
	for _, interrupt := range []bool{false, true} {
		name := "steer"
		if interrupt {
			name = "cancel"
		}
		t.Run(name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), time.Second)
			defer cancel()
			shells := shell.New(nil)
			t.Cleanup(shells.Close)
			a := laneProcess(t, shells)
			h := &laneStopHost{started: make(chan struct{})}
			l := &Loop{
				Tools: tool.New(
					t.TempDir(),
					shells,
					fakeSubagents{machines: func(ctx context.Context) string {
						select {
						case <-h.started:
						case <-ctx.Done():
							return "timed out"
						}
						if interrupt {
							cancel()
						} else {
							h.pending.Store(true)
							_, _ = shells.Stop(ctx, a, true)
						}
						return "tail arrived"
					}},
				),
			}
			calls := []llm.ToolCall{
				shellPoll("a1", a, 30000),
				shellPoll("a2", a, 0),
				{ID: "tail", Name: tool.MachinesTool},
				{
					ID:        "barrier",
					Name:      "write_file",
					Arguments: []byte(`{"path":"must-not-run","content":"bad"}`),
				},
			}
			err := l.call(ctx, h, &turn{}, calls)
			if interrupt && !errors.Is(err, context.Canceled) || !interrupt && err != nil {
				t.Fatalf("call error = %v", err)
			}
			want := 4
			if interrupt {
				want = 3
			}
			if len(h.records) != want {
				t.Fatalf("recorded %d results, want %d: %+v", len(h.records), want, h.records)
			}
			for i, m := range h.records {
				if m.ToolCallID != calls[i].ID {
					t.Fatalf("result %d out of order: %+v", i, m)
				}
			}
			hole := h.records[1]
			if h.starts.Load() != 1 {
				t.Fatal("blocked poll started after admission stopped")
			}
			if hole.Run != nil || hole.Failed != interrupt || hole.Skipped == interrupt {
				t.Fatalf("undispatched hole reported execution: %+v", hole)
			}
			if h.records[2].Text != "tail arrived" || h.records[2].Run == nil {
				t.Fatalf("tail observation lost: %+v", h.records[2])
			}
			if !interrupt && (!h.records[3].Skipped || h.records[3].Run != nil) {
				t.Fatal("serial boundary executed after steering")
			}
		})
	}
}

func TestReadLanesWrapRepeatedResource(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	shells := shell.New(nil)
	t.Cleanup(shells.Close)
	a := laneProcess(t, shells)
	l := &Loop{
		Tools: tool.New(
			t.TempDir(),
			shells,
			fakeSubagents{machines: func(ctx context.Context) string {
				return tool.CallFrom(ctx).ID
			}},
		),
	}
	var calls []llm.ToolCall
	for i := range 3 * maxOutstandingReads {
		id := fmt.Sprintf("c%d", i)
		if i%2 == 0 {
			calls = append(calls, shellPoll(id, a, 0))
		} else {
			calls = append(calls, llm.ToolCall{ID: id, Name: tool.MachinesTool})
		}
	}
	h := &host{}
	if err := l.call(ctx, h, &turn{}, calls); err != nil {
		t.Fatal(err)
	}
	if len(h.records) != len(calls) {
		t.Fatalf("recorded %d results, want %d", len(h.records), len(calls))
	}
	for i, m := range h.records {
		if m.ToolCallID != calls[i].ID || m.Run == nil || m.Failed || m.Skipped {
			t.Fatalf("result %d = %+v", i, m)
		}
	}
}

type laneRecordingHost struct {
	recordingHost
	starts chan struct{}
}

func (h *laneRecordingHost) Activity(text string) {
	if text == "running shell" {
		h.starts <- struct{}{}
	}
}

func TestReadLaneWaitsForSuccessfulRecord(t *testing.T) {
	for _, fail := range []bool{false, true} {
		t.Run(fmt.Sprintf("failure=%t", fail), func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
			defer cancel()
			shells := shell.New(nil)
			t.Cleanup(shells.Close)
			a := laneProcess(t, shells)
			entered, release := make(chan struct{}), make(chan struct{})
			failure := errors.New("record failed")
			h := &laneRecordingHost{starts: make(chan struct{}, 2)}
			h.record = func(m event.Message) error {
				if m.ToolCallID != "a1" {
					return nil
				}
				close(entered)
				select {
				case <-release:
				case <-ctx.Done():
					return ctx.Err()
				}
				if fail {
					return failure
				}
				return nil
			}
			l := &Loop{Tools: tool.New(t.TempDir(), shells, nil)}
			done := make(chan error, 1)
			go func() { done <- l.call(ctx, h, &turn{}, []llm.ToolCall{shellPoll("a1", a, 0), shellPoll("a2", a, 0)}) }()
			select {
			case <-entered:
			case <-ctx.Done():
				t.Fatal("first result was not recorded")
			}
			<-h.starts
			select {
			case <-h.starts:
				t.Fatal("successor started before Record returned")
			case <-time.After(20 * time.Millisecond):
			}
			close(release)
			err := <-done
			if fail {
				if !errors.Is(err, failure) || len(h.starts) != 0 || len(h.records) != 0 {
					t.Fatalf(
						"record failure admitted a successor: err=%v starts=%d records=%+v",
						err,
						len(h.starts),
						h.records,
					)
				}
			} else if err != nil || len(h.starts) != 1 || len(h.records) != 2 {
				t.Fatalf(
					"successful record did not release successor: err=%v starts=%d records=%+v",
					err,
					len(h.starts),
					h.records,
				)
			}
		})
	}
}
