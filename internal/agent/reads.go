package agent

import (
	"cmp"
	"context"
	"sync"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// maxOutstandingReads bounds active and retained results independently of workers.
const maxOutstandingReads = 16

type readCompletion struct {
	index int
	outcome
}

type readSlot struct {
	outcome
	key            string
	started, ready bool
}

// readWindow belongs to the loop; workers only send indexed completions.
type readWindow struct {
	next, retired, active int
	slots                 [maxOutstandingReads]readSlot
	owned                 map[string]bool
	stopped               bool
	failure               error
}

func (w *readWindow) admits(count int) bool {
	return !w.stopped && w.failure == nil && w.retired < count && w.active < maxParallelReads
}

// candidate looks past blocked resource lanes within a bounded original-index window.
func (w *readWindow) candidate(tools *tool.Set, calls []llm.ToolCall) (int, bool) {
	for i := w.retired; i < min(len(calls), w.retired+maxOutstandingReads); i++ {
		slot := &w.slots[i%maxOutstandingReads]
		if slot.started || slot.ready {
			continue
		}
		if slot.key == "" {
			slot.key = tools.ReadKey(calls[i])
		}
		if w.owned[slot.key] {
			continue
		}
		return i, true
	}
	return 0, false
}

func (w *readWindow) start(index int) {
	slot := &w.slots[index%maxOutstandingReads]
	slot.started = true
	if slot.key != tool.IndependentRead {
		if w.owned == nil {
			w.owned = make(map[string]bool)
		}
		w.owned[slot.key] = true
	}
	w.next = max(w.next, index+1)
	w.active++
}

// stop closes only holes before started work, leaving the untouched suffix to call.
func (w *readWindow) stop(err error) {
	w.stopped = true
	w.failure = cmp.Or(w.failure, err)
	for i := w.retired; i < w.next; i++ {
		slot := &w.slots[i%maxOutstandingReads]
		if slot.started || slot.ready {
			continue
		}
		slot.outcome = skippedOutcome()
		if w.failure != nil {
			slot.outcome = unstartedOutcome(w.failure)
		}
		slot.ready = true
	}
}

func (w *readWindow) stopping(ctx context.Context, h Host) bool {
	if w.stopped {
		return true
	}
	err := ctx.Err()
	if err == nil && !h.PendingSteer() {
		return false
	}
	w.stop(err)
	return true
}

// reads refills free workers without crossing serial calls or unrecorded resource users.
func (l *Loop) reads(ctx context.Context, h Host, t *turn, calls []llm.ToolCall) (int, error) {
	ctx, cancel := context.WithCancel(ctx)
	var workers sync.WaitGroup
	defer func() { cancel(); workers.Wait() }()
	// active includes queued completions, so every send fits even after Record fails.
	completed := make(chan readCompletion, maxParallelReads)
	var w readWindow
	for {
		l.dispatchReads(ctx, h, &w, calls, completed, &workers)
		if err := w.retire(h, t, calls); err != nil {
			return w.next, err
		}
		if w.active == 0 {
			return w.next, cmp.Or(w.failure, ctx.Err())
		}
		result := <-completed
		w.active--
		slot := &w.slots[result.index%maxOutstandingReads]
		slot.outcome, slot.ready = result.outcome, true
		if result.err != nil {
			w.stop(result.err)
		}
		if err := w.retire(h, t, calls); err != nil {
			return w.next, err
		}
	}
}

func (l *Loop) dispatchReads(
	ctx context.Context, h Host, w *readWindow, calls []llm.ToolCall,
	completed chan<- readCompletion, workers *sync.WaitGroup,
) {
	for w.admits(len(calls)) && !w.stopping(ctx, h) {
		index, ok := w.candidate(l.Tools, calls)
		if !ok {
			return
		}
		w.start(index)
		workers.Go(func() { completed <- readCompletion{index, l.invoke(ctx, h, calls[index])} })
	}
}

// retire records the completed prefix, releasing resource ownership only on success.
func (w *readWindow) retire(h Host, t *turn, calls []llm.ToolCall) error {
	for w.retired < w.next && w.slots[w.retired%maxOutstandingReads].ready {
		index := w.retired
		slot := &w.slots[index%maxOutstandingReads]
		outcomes := [1]outcome{slot.outcome}
		if slot.started && outcomes[0].err == nil {
			t.count(h, outcomes[:])
		}
		if err := w.record(h, calls[index], outcomes[0]); err != nil {
			return err
		}
		if slot.started {
			delete(w.owned, slot.key)
		}
		*slot = readSlot{}
		w.retired++
	}
	return nil
}

func (w *readWindow) record(h Host, call llm.ToolCall, o outcome) error {
	if o.err != nil {
		w.failure = cmp.Or(w.failure, o.err)
		o = unstartedOutcome(o.err)
	}
	return recordOutcome(h, call, o)
}

func unstartedOutcome(err error) outcome {
	return outcome{text: "Not executed: " + err.Error(), failed: true}
}
