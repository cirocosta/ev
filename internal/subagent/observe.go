package subagent

import (
	"context"
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/tool"
)

var _ tool.AsyncSubagents = (*Runner)(nil)

// Observe starts the child of call, or finds it started, and follows only
// the turn of its task. Canceling observation withdraws approval relays,
// but never interrupts the child.
func (r *Runner) Observe(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) (result tool.Result) {
	t, err := r.target(ctx, call, request)
	if err != nil {
		return launchFailure(err, call, request)
	}
	defer t.cleanup()
	if t.pump != nil {
		var stop func()
		ctx, stop = t.pump(ctx)
		defer stop()
		defer func() {
			if cause := context.Cause(
				ctx,
			); cause != nil && !errors.Is(cause, context.Canceled) &&
				!errors.Is(cause, context.DeadlineExceeded) {
				result.Text = cause.Error()
				result.Failed = true
			}
		}()
	}
	return t.observe(ctx, call, request)
}

func (t *target) observe(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) tool.Result {
	child := event.ChildID(call.Session, call.ID)
	w := &waiter{
		target: t,
		call:   call,
		child:  child,
		task:   event.TaskInputID(child),
		text:   request.Task,
	}
	if err := t.launching(call); err != nil {
		return launchFailure(err, call, request)
	}
	if err := t.start(ctx, call, request.Task, child); err != nil {
		return w.startFailure(err, request)
	}
	// the replay verifies ownership too, rather than trusting an
	// idempotent create response.
	w.catchUp = true
	err := w.follow(ctx)
	w.catchUp = false
	if !errors.Is(err, errLive) && !errors.Is(err, errDone) {
		return tool.Result{Text: err.Error(), Failed: true, Facts: w.facts()}
	}
	if call.ChildStarted != nil {
		if err := call.ChildStarted(*w.facts().Subagent); err != nil {
			return tool.Result{Text: err.Error(), Failed: true, Facts: w.facts()}
		}
	}
	if w.view.ended {
		text, failed := w.result()
		return tool.Result{Text: text, Failed: failed, Facts: w.facts()}
	}
	text, failed := w.run(ctx)
	return tool.Result{Text: text, Failed: failed, Facts: w.facts()}
}

func launchFailure(err error, call tool.Call, request tool.SubagentRequest) tool.Result {
	result := tool.Result{Text: err.Error(), Failed: true}
	var permanent launchError
	if errors.As(err, &permanent) {
		result.Facts = &event.Facts{Subagent: &event.SubagentFacts{
			Child: event.ChildID(
				call.Session,
				call.ID,
			),
			Machine: request.Machine,
			Status:  event.Failed,
		}}
	}
	return result
}

// Stop interrupts only a verified child and never acquires control from a user.
func (r *Runner) Stop(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) tool.Result {
	request.Action = "stop"
	t, err := r.target(ctx, call, request)
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	defer t.cleanup()
	child, err := t.resolve(ctx, call.Session, request.Session)
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	w := &waiter{
		target:  t,
		call:    call,
		child:   child,
		task:    event.TaskInputID(child),
		quiet:   true,
		catchUp: true,
	}
	err = w.follow(ctx)
	if err == nil {
		return tool.Result{
			Text:   "stop observation ended without a live child",
			Failed: true,
			Facts:  w.facts(),
		}
	}
	if errors.Is(err, errDone) {
		return tool.Result{
			Text:  "subagent " + event.Short(child) + " already finished",
			Facts: w.facts(),
		}
	}
	if !errors.Is(err, errLive) {
		return tool.Result{Text: err.Error(), Failed: true, Facts: w.facts()}
	}
	if err := w.checkParent(); err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	if c := w.view.controller; c != "" && c != clientID(call) {
		return tool.Result{
			Text: fmt.Sprintf(
				"the user controls subagent %s; it keeps running",
				event.Short(child),
			),
			Failed: true,
			Facts:  w.facts(),
		}
	}
	turn := w.view.state.Turn
	if turn == "" {
		return tool.Result{
			Text: "subagent " + event.Short(child) +
				" has no running turn; launch may still be pending; wait until it starts and retry stop",
			Failed: true,
			Facts:  w.facts(),
		}
	}
	if err := t.client.Interrupt(ctx, child, turn); err != nil {
		return tool.Result{Text: err.Error(), Failed: true, Facts: w.facts()}
	}
	return tool.Result{Text: "stop requested for subagent " + event.Short(child), Facts: w.facts()}
}

func (w *waiter) startFailure(err error, request tool.SubagentRequest) tool.Result {
	request.Machine = w.target.machine
	result := launchFailure(err, w.call, request)
	if result.Facts == nil {
		result.Facts = w.facts()
	}
	return result
}
