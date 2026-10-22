package agent

import (
	"cmp"
	"context"
	"sync"

	"github.com/cirocosta/ev/internal/llm"
)

// maxOutstandingReads bounds retained results behind a slow prefix as well
// as running calls. Retiring an undispatched call also frees its slot.
const maxOutstandingReads = 2 * maxParallelReads

type readCompletion struct {
	index int
	outcome
}

type readSlot struct {
	outcome
	ready bool
}

// readWindow belongs to the loop; workers only send indexed completions.
type readWindow struct {
	next, retired, active int
	slots                 [maxOutstandingReads]readSlot
	failure               error
}

func (w *readWindow) admits(count int) bool {
	return w.failure == nil && w.next < count && w.active < maxParallelReads &&
		w.next-w.retired < maxOutstandingReads
}

// reads refills freed slots without crossing the segment's serial boundary.
func (l *Loop) reads(ctx context.Context, h Host, t *turn, calls []llm.ToolCall) (int, error) {
	ctx, cancel := context.WithCancel(ctx)
	var workers sync.WaitGroup
	defer func() {
		cancel()
		workers.Wait()
	}()
	// active includes queued completions until the owner receives them, so
	// every remaining send fits even if persistence fails and we stop reading.
	completed := make(chan readCompletion, maxParallelReads)
	var w readWindow
	for {
		for w.admits(len(calls)) && ctx.Err() == nil && !h.PendingSteer() {
			index := w.next
			w.next++
			w.active++
			workers.Go(
				func() { completed <- readCompletion{index, l.invoke(ctx, h, calls[index])} },
			)
		}
		if w.active == 0 {
			return w.next, cmp.Or(w.failure, ctx.Err())
		}
		result := <-completed
		w.active--
		w.slots[result.index%maxOutstandingReads] = readSlot{result.outcome, true}
		if err := w.retire(h, t, calls); err != nil {
			return w.next, err
		}
	}
}

// retire persists only the completed prefix, including after cancellation.
// Empty slots differ from completed calls whose outcome has no result.
func (w *readWindow) retire(h Host, t *turn, calls []llm.ToolCall) error {
	for w.retired < w.next && w.slots[w.retired%maxOutstandingReads].ready {
		index := w.retired
		slot := &w.slots[index%maxOutstandingReads]
		outcomes := [1]outcome{slot.outcome}
		*slot = readSlot{}
		w.retired++
		t.count(h, outcomes[:])
		if outcomes[0].err != nil {
			w.failure = cmp.Or(w.failure, outcomes[0].err)
			continue
		}
		if err := recordOutcome(h, calls[index], outcomes[0]); err != nil {
			return err
		}
	}
	return nil
}
