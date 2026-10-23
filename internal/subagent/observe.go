package subagent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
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
) tool.Result {
	if request.Action == "models" {
		return r.models(ctx, call, request)
	}
	t, err := r.target(ctx, call, request)
	if err != nil {
		return launchFailure(err, call, request)
	}
	child := event.ChildID(call.Session, call.ID)
	w := &waiter{
		target: t,
		call:   call,
		child:  child,
		task:   event.TaskInputID(child),
		text:   request.Task,
	}
	if err := t.start(ctx, call, request, child); err != nil {
		return w.startFailure(err, request)
	}
	// the replay verifies ownership too, rather than trusting an
	// idempotent create response.
	w.catchUp = true
	err = w.follow(ctx)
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
	t, err := r.target(ctx, call, request)
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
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

// models discovers the execution host's catalog without starting a child.
func (r *Runner) models(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) tool.Result {
	t, err := r.target(ctx, call, request)
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	catalog, err := t.client.Models(ctx)
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	data, err := json.Marshal(struct {
		Machine string `json:"machine"`
		Note    string `json:"note"`
		server.Models
	}{Machine: t.machine, Note: "Models are suggestions, not an exhaustive list. Effort support depends on the provider; Chat Completions ignores effort.", Models: catalog})
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	return tool.Result{Text: string(data)}
}
