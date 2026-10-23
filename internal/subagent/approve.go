package subagent

import (
	"context"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

// relay asks the parent session to answer one approval of the child.
type relay struct {
	id     string
	cancel context.CancelFunc
	done   chan struct{}
}

// syncRelay relays the approval that waits in the awaited turn, once the
// replay ended, and withdraws a relayed one that was decided elsewhere,
// ended with its turn, or now belongs to a user who took control of the
// child: only the controller can decide.
func (w *waiter) syncRelay() {
	v := &w.view
	var waiting *event.Approval
	controls := v.controller == "" || v.controller == clientID(w.call)
	if v.live && !w.quiet && controls && v.turn != "" && v.state.Turn == v.turn {
		waiting = v.state.Approval
	}
	if w.relay != nil && (waiting == nil || waiting.ID != w.relay.id) {
		w.stopRelay()
	}
	if waiting != nil && w.relay == nil && w.call.Approve != nil &&
		(!waiting.Required || w.call.Confirm != nil) {
		w.relay = w.startRelay(*waiting)
	}
}

// startRelay asks the parent's user about approval and sends the answer
// to the child. The parent session asks one approval at a time.
func (w *waiter) startRelay(approval event.Approval) *relay {
	ctx, cancel := context.WithCancel(w.ctx)
	r := &relay{id: approval.ID, cancel: cancel, done: make(chan struct{})}
	effect := fmt.Sprintf("subagent on %s %s: %s",
		w.target.machine, event.Short(w.child), approval.Effect)
	go func() {
		defer close(r.done)
		approved, err := w.relayDecision(ctx, approval, effect)
		if ctx.Err() != nil {
			return
		}
		decision := event.Decision{Approval: approval.ID, Approved: approved && err == nil}
		if !decision.Approved {
			decision.Reason = "denied in the parent session"
		}
		w.decide(ctx, decision)
	}()
	return r
}

func (w *waiter) relayDecision(
	ctx context.Context,
	approval event.Approval,
	effect string,
) (bool, error) {
	if approval.Required {
		if w.call.Confirm == nil {
			return false, fmt.Errorf(
				"mandatory child approval cannot use ordinary full-access approval",
			)
		}
		return w.call.Confirm(ctx, llm.ToolCall{ID: w.call.ID, Name: tool.SubagentTool}, effect)
	}
	return w.call.Approve(ctx, effect)
}

// decide sends the user's answer until it arrives, until the approval no
// longer waits, which cancels ctx, or until the child can never take it.
// Other refusals clear on their own: a tailnet owner check while Tailscale
// restarts, or a proxy error.
func (w *waiter) decide(ctx context.Context, decision event.Decision) {
	for {
		err := w.target.client.Decide(ctx, w.child, decision)
		if err == nil || final(err) {
			return
		}
		select {
		case <-ctx.Done():
			return
		case <-time.After(decideRetry):
		}
	}
}

// final reports a refusal that sending again cannot change: a user took
// control of the child, or the child is gone.
func final(err error) bool {
	return client.IsCode(err, server.CodeNotController) ||
		client.IsCode(err, server.CodeClosed) ||
		client.IsCode(err, server.CodeNotFound)
}

// decideRetry is the pause before a decision is sent again; a variable so
// that tests can shorten it.
var decideRetry = time.Second

// stopRelay withdraws the relayed approval, if any, and waits until the
// parent session no longer asks.
func (w *waiter) stopRelay() {
	if w.relay == nil {
		return
	}
	w.relay.cancel()
	<-w.relay.done
	w.relay = nil
}
