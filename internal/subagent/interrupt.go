package subagent

import (
	"cmp"
	"context"
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
)

// interrupt stops the child's turn after the parent's turn ended, and
// waits briefly for the child to record the end. A child that a user took
// control of keeps running.
func (w *waiter) interrupt() (string, bool) {
	w.quiet = true
	interrupted := w.name() + ": interrupted"
	ctx, cancel := context.WithTimeout(context.Background(), interruptWait)
	defer cancel()
	if !w.view.live {
		// the replay did not end yet: learn the open turn first.
		w.catchUp = true
		err := w.follow(ctx)
		w.catchUp = false
		if errors.Is(err, errDone) {
			return w.result()
		}
	}
	turn := cmp.Or(w.view.turn, w.view.state.Turn)
	if turn == "" {
		return interrupted, true
	}
	err := w.target.client.Interrupt(ctx, w.child, turn)
	if client.IsCode(err, server.CodeNotController) {
		return fmt.Sprintf(
			"the user controls subagent %s; it keeps running",
			event.Short(w.child),
		), true
	}
	if err == nil && errors.Is(w.follow(ctx), errDone) {
		return w.result()
	}
	return interrupted, true
}
