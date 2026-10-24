package agent

import (
	"context"
	"errors"
	"fmt"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestReadSlotRefillsBeforeSlowPrefixFinishes(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	fifth := make(chan struct{})
	l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		switch id {
		case "c0":
			select {
			case <-fifth:
			case <-ctx.Done():
			}
		case "c4":
			close(fifth)
		}
		return id
	}})
	cs := machineCalls(5)
	h := &host{}
	if err := l.call(ctx, h, &turn{}, cs); err != nil {
		t.Fatalf("a free read slot was not refilled: %v", err)
	}
	if got, want := results(
		h,
	), []string{
		"c0:c0",
		"c1:c1",
		"c2:c2",
		"c3:c3",
		"c4:c4",
	}; !slices.Equal(
		got,
		want,
	) {
		t.Fatalf("results = %q, want %q", got, want)
	}
}

func TestReadWindowReachesLaterStraggler(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), time.Second)
	defer cancel()
	later := make(chan struct{})
	l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		switch id {
		case "c0":
			select {
			case <-later:
			case <-ctx.Done():
			}
		case "c8":
			close(later)
		}
		return id
	}})
	h := &host{}
	if err := l.call(ctx, h, &turn{}, machineCalls(16)); err != nil {
		t.Fatalf("later independent work could not start behind a slow prefix: %v", err)
	}
	if len(h.records) != 16 {
		t.Fatalf("recorded %d results, want 16", len(h.records))
	}
}

type recordingHost struct {
	host
	record func(event.Message) error
}

func (h *recordingHost) Record(m event.Message) error {
	if h.record != nil {
		if err := h.record(m); err != nil {
			return err
		}
	}
	return h.host.Record(m)
}

func TestReadPrefixRecordsWhileLaterReadRuns(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 2*time.Second)
	defer cancel()
	recorded := make(chan struct{})
	l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		if id == "c1" {
			select {
			case <-recorded:
			case <-ctx.Done():
			}
		}
		return id
	}})
	h := &recordingHost{record: func(m event.Message) error {
		if m.ToolCallID == "c0" {
			close(recorded)
		}
		return nil
	}}
	if err := l.call(ctx, h, &turn{}, machineCalls(2)); err != nil {
		t.Fatalf("completed prefix waited for later reads: %v", err)
	}
}

func machineCalls(n int) []llm.ToolCall {
	cs := make([]llm.ToolCall, n)
	for i := range cs {
		cs[i] = llm.ToolCall{ID: fmt.Sprintf("c%d", i), Name: tool.MachinesTool}
	}
	return cs
}

func TestReadWindowBoundsBacklogAndWraps(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	const count = 2*maxOutstandingReads + 1
	started := make(chan string, count)
	release := make(chan struct{})
	l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
		id := tool.CallFrom(ctx).ID
		started <- id
		if id == "c0" {
			select {
			case <-release:
			case <-ctx.Done():
			}
		}
		return id
	}})
	h := &host{}
	done := make(chan error, 1)
	go func() { done <- l.call(ctx, h, &turn{}, machineCalls(count)) }()
	for range maxOutstandingReads {
		select {
		case <-started:
		case <-ctx.Done():
			t.Fatal("the bounded read window did not fill")
		}
	}
	select {
	case id := <-started:
		t.Fatalf("%s exceeded the outstanding read limit", id)
	case <-time.After(30 * time.Millisecond):
	}
	close(release)
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	got := results(h)
	if len(got) != count {
		t.Fatalf("results = %d, want %d", len(got), count)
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

func TestReadRecordFailureCancelsAndJoinsWorkers(t *testing.T) {
	for _, buffered := range []bool{false, true} {
		t.Run(fmt.Sprintf("buffered=%v", buffered), func(t *testing.T) {
			ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
			defer cancel()
			var began sync.WaitGroup
			began.Add(maxParallelReads)
			var running atomic.Int32
			recording := make(chan struct{})
			fail := make(chan struct{})
			completed := make(chan struct{})
			l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
				running.Add(1)
				defer running.Add(-1)
				id := tool.CallFrom(ctx).ID
				began.Done()
				began.Wait()
				if id == "c0" {
					return id
				}
				if buffered && id == "c1" {
					<-recording
					close(completed)
					return id
				}
				<-ctx.Done()
				return id
			}})
			failure := errors.New("injected record failure")
			h := &recordingHost{record: func(event.Message) error {
				close(recording)
				<-fail
				return failure
			}}
			done := make(chan error, 1)
			go func() { done <- l.call(ctx, h, &turn{}, machineCalls(12)) }()
			select {
			case <-recording:
			case <-ctx.Done():
				t.Fatal("the first completed result was not recorded")
			}
			if buffered {
				select {
				case <-completed:
				case <-ctx.Done():
					t.Fatal("sibling completion did not arrive during Record")
				}
			}
			close(fail)
			if err := <-done; !errors.Is(err, failure) || running.Load() != 0 {
				t.Fatalf("err = %v, workers still running = %d", err, running.Load())
			}
			if len(h.records) != 0 {
				t.Fatal("recording continued after persistence failed")
			}
		})
	}
}

func TestReadCancellationPreservesCompletedTail(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	started := make(chan struct{}, maxOutstandingReads)
	release := make(chan struct{})
	l := withFakes(nil, fakeSubagents{machines: func(ctx context.Context) string {
		started <- struct{}{}
		if tool.CallFrom(ctx).ID == "c0" {
			<-release
		}
		return "settled"
	}})
	h := &host{}
	done := make(chan error, 1)
	go func() { done <- l.call(ctx, h, &turn{}, machineCalls(maxOutstandingReads+4)) }()
	for range maxOutstandingReads {
		select {
		case <-started:
		case <-ctx.Done():
			close(release)
			t.Fatal("read window did not fill")
		}
	}
	cancel()
	close(release)
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("err = %v", err)
	}
	if got := results(h); len(got) != maxOutstandingReads {
		t.Fatalf(
			"recorded %d results, want all %d admitted calls: %q",
			len(got),
			maxOutstandingReads,
			got,
		)
	}
	for i, r := range results(h) {
		if !strings.HasPrefix(r, fmt.Sprintf("c%d:settled", i)) {
			t.Errorf("arrived result %d lost or reordered: %q", i, r)
		}
	}
}

func TestReadPersistenceFailureStopsSerialBoundary(t *testing.T) {
	var ran atomic.Int32
	l := withFakes(nil, fakeSubagents{
		machines: func(context.Context) string { return "ok" },
		run:      func(context.Context, tool.Call) string { ran.Add(1); return "unexpected" },
	})
	failure := errors.New("injected record failure")
	h := &recordingHost{record: func(m event.Message) error {
		if m.ToolCallID == "c1" {
			return failure
		}
		return nil
	}}
	cs := append(
		machineCalls(2),
		llm.ToolCall{
			ID:        "child",
			Name:      tool.SubagentTool,
			Arguments: []byte(`{"task":"must not start"}`),
		},
	)
	if err := l.call(t.Context(), h, &turn{}, cs); !errors.Is(err, failure) || ran.Load() != 0 {
		t.Fatalf("err = %v, subagents started = %d", err, ran.Load())
	}
}

func TestReadWindowRetiresUndispatchedCalls(t *testing.T) {
	w := readWindow{next: 2}
	w.slots[0] = readSlot{outcome: outcome{err: context.Canceled}, ready: true}
	w.slots[1] = readSlot{outcome: outcome{text: "arrived"}, started: true, ready: true}
	h := &host{}
	var turn turn
	if err := w.retire(h, &turn, machineCalls(2)); err != nil {
		t.Fatal(err)
	}
	if w.retired != 2 || !errors.Is(w.failure, context.Canceled) || w.admits(3) {
		t.Fatalf("undispatched slot blocked retirement or admitted more calls: %+v", w)
	}
	if got, want := results(
		h,
	), []string{
		"c0:Not executed: context canceled",
		"c1:arrived",
	}; !slices.Equal(
		got,
		want,
	) {
		t.Fatalf("results = %q, want %q", got, want)
	}
	if !h.records[0].Failed || h.records[0].Run != nil || turn.calls != 1 {
		t.Fatal("undispatched call was counted or reported as executed")
	}
	if w.slots[0].ready || w.slots[1].ready || w.slots[1].text != "" {
		t.Fatal("retired slots retained their outcomes")
	}
}
