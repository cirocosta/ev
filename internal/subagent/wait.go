package subagent

import (
	"context"
	"errors"
	"fmt"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

// waiter follows one child until the turn that ran its task ends.
type waiter struct {
	runner *Runner
	target *target
	call   tool.Call
	child  string
	// task is the id of the child's task input, and text its text when
	// this call gave it (empty when waiting again).
	task, text string

	// ctx bounds the current follow and the approvals it relays.
	ctx context.Context
	// quiet stops relaying approvals once the call was interrupted.
	quiet bool
	// observe detaches on cancellation and pins the original task result.
	observe bool
	// catchUp ends a follow at the end of its replay.
	catchUp bool
	relay   *relay
	view    view
}

// view is what the waiter knows from the child's log; a refused cursor
// starts it over.
type view struct {
	state event.State
	// live is set once the replay of a connection ended.
	live bool
	// turn is the turn that delivered the task, empty until it did.
	turn  string
	ended bool
	// controller is the client that controls the child, as last reported.
	controller string
	open       turnResult
	last       *turnResult
}

// turnResult is one turn of the child and its last assistant text.
type turnResult struct {
	start, end time.Time
	status     string
	err        string
	text       string
}

// run waits for the child's answer within the call limit.
func (w *waiter) run(ctx context.Context) (string, bool) {
	limited, cancel := context.WithTimeoutCause(ctx, callLimit, errTimeout)
	defer cancel()
	stop := w.report()
	defer stop()
	err := w.follow(limited)
	switch {
	case errors.Is(err, errDone):
		return w.result()
	case ctx.Err() != nil:
		if w.observe {
			return w.name() + ": observation detached; the child may still run", true
		}
		return w.interrupt()
	case errors.Is(err, errUnreachable):
		return fmt.Sprintf("%s unreachable for %s; it may still run. %s",
			w.name(), span(silenceLimit), w.target.hint(w.child)), true
	case errors.Is(err, errTimeout):
		return fmt.Sprintf("%s still running after %s. %s",
			w.name(), span(callLimit), w.target.hint(w.child)), true
	case client.IsCode(err, server.CodeNotFound):
		return fmt.Sprintf("no session %s on %s", w.child, w.target.machine), true
	}
	return err.Error(), true
}

// follow delivers the child's events to handle until the awaited turn
// ends, ctx ends, or the child's server stays unreachable for the silence
// limit. A refused cursor starts over from the first event.
func (w *waiter) follow(ctx context.Context) error {
	ctx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	silent := time.AfterFunc(silenceLimit, func() { cancel(errUnreachable) })
	defer silent.Stop()
	w.ctx = ctx
	defer w.stopRelay()
	err := w.stream(ctx, silent)
	for client.IsCode(err, server.CodeCursor) {
		w.stopRelay()
		w.view = view{}
		err = w.stream(ctx, silent)
	}
	if ctx.Err() != nil {
		return context.Cause(ctx)
	}
	return err
}

// stream follows the child from the last folded event. Any event proves
// the server reachable; a lost connection starts the silence limit.
func (w *waiter) stream(ctx context.Context, silent *time.Timer) error {
	options := client.FollowOptions{
		Session: w.child,
		After:   w.view.state.LastSeq,
		OnConnection: func(up bool) {
			if !up {
				silent.Reset(silenceLimit)
			}
		},
	}
	return w.target.client.Follow(ctx, options, func(e event.Event) error {
		silent.Stop()
		return w.handle(e)
	})
}

// handle folds one event of the child and reports errDone when the
// awaited turn ended.
func (w *waiter) handle(e event.Event) error {
	v := &w.view
	if err := w.fold(e); err != nil {
		return err
	}
	switch e.Type {
	case event.TypeSession:
		return w.checkParent()
	case event.TypeTurnStart:
		v.open = turnResult{start: e.Time}
	case event.TypeMessage:
		w.message(e.Message)
	case event.TypeInput:
		if e.Input.ID == w.task && w.text != "" && e.Input.Text != w.text {
			return fmt.Errorf("%s already ran another task for call %s; retry with a new call",
				w.name(), w.call.ID)
		}
	case event.TypeDiscard:
		if e.Discard.Input == w.task {
			if w.observe {
				v.ended = true
				v.last = &turnResult{status: event.Failed, err: e.Discard.Reason}
				return errDone
			}
			return fmt.Errorf("%s did not run its task: %s", w.name(), e.Discard.Reason)
		}
	case event.TypeTurnEnd:
		return w.turnEnd(e)
	case event.TypeControl:
		v.controller = e.Control.Client
	case event.TypeLive:
		v.controller = e.Live.Controller
		return w.live()
	}
	w.syncRelay()
	return nil
}

// live marks the end of a replay: a wait again may be over, a catch-up
// is, and an approval that waits may now be relayed.
func (w *waiter) live() error {
	w.view.live = true
	switch {
	case w.view.ended:
		return errDone
	case w.catchUp:
		return errLive
	}
	w.syncRelay()
	return nil
}

// checkParent refuses to wait on a session that this session did not
// start.
func (w *waiter) checkParent() error {
	p := w.view.state.Session.Parent
	if p == nil || p.Session != w.call.Session {
		return fmt.Errorf("%s is not a subagent of this session", w.child)
	}
	return nil
}

func (w *waiter) message(m *event.Message) {
	v := &w.view
	if m.Input == w.task {
		v.turn = v.state.Turn
	}
	if m.Role == llm.Assistant && m.Text != "" {
		v.open.text = m.Text
	}
}

func (w *waiter) turnEnd(e event.Event) error {
	v := &w.view
	ended := v.open
	ended.end, ended.status, ended.err = e.Time, e.TurnEnd.Status, e.TurnEnd.Error
	v.last = &ended
	v.open = turnResult{}
	w.syncRelay()
	if e.TurnEnd.ID != v.turn || v.turn == "" {
		return nil
	}
	v.ended = true
	// waiting again, a replay may hold later turns; the last one answers.
	if !w.observe && w.text == "" && !v.live {
		return nil
	}
	return errDone
}

// result formats the last ended turn of the child.
func (w *waiter) result() (string, bool) {
	t := w.view.last
	outcome, failed := "interrupted", true
	switch t.status {
	case event.Done:
		outcome, failed = "done in "+span(t.end.Sub(t.start)), false
	case event.Failed:
		outcome = "failed: " + t.err
	}
	text := fmt.Sprintf("%s: %s (ev resume %s)", w.name(), outcome, event.Short(w.child))
	if t.text != "" {
		text += "\n\n" + tool.CapAt(t.text, maxAnswer)
	}
	return text, failed
}

// name names the child and its machine at the start of a result.
func (w *waiter) name() string {
	return fmt.Sprintf("subagent %s on %s", event.Short(w.child), w.target.machine)
}

// report shows the wait in the parent's status row until the returned
// function is called.
func (w *waiter) report() func() {
	if w.call.Activity == nil {
		return func() {}
	}
	start := time.Now()
	session := w.call.Session
	w.runner.wait(session, 1)
	stop, done := make(chan struct{}), make(chan struct{})
	go func() {
		defer close(done)
		ticker := time.NewTicker(statusEvery)
		defer ticker.Stop()
		for {
			w.call.Activity(w.status(start))
			select {
			case <-ticker.C:
			case <-stop:
				return
			}
		}
	}()
	return func() {
		close(stop)
		<-done
		w.runner.wait(session, -1)
	}
}

// status is the parent's status row: this call, or how many wait.
func (w *waiter) status(start time.Time) string {
	if n := w.runner.waits(w.call.Session); n > 1 {
		return fmt.Sprintf("subagents (%d)", n)
	}
	return fmt.Sprintf("subagent on %s (%s)", w.target.machine, span(time.Since(start)))
}

// wait adds delta to the calls of session that wait.
func (r *Runner) wait(session string, delta int) {
	r.mu.Lock()
	defer r.mu.Unlock()
	r.waiting[session] += delta
	if r.waiting[session] == 0 {
		delete(r.waiting, session)
	}
}

func (r *Runner) waits(session string) int {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.waiting[session]
}

// fold applies one event of the child and relays a live tool result as
// activity, named by the call the fold had open before the result.
func (w *waiter) fold(e event.Event) error {
	if e.Seq == 0 {
		return nil
	}
	call, done := w.completed(e)
	if err := w.view.state.Apply(e); err != nil {
		return err
	}
	if done {
		w.call.ChildActivity(event.Event{
			Type: event.TypeChildActivity,
			Time: e.Time,
			ChildActivity: &event.ChildActivity{
				Child:   w.child,
				Machine: w.target.machine,
				Tool:    tool.CapAt(call.Name, 128),
				Hint:    tool.CallHint(call),
				Failed:  e.Message.Failed,
			},
		})
	}
	return nil
}

// completed returns the open call that e answers. A replay is not
// relayed: its results are history, not activity.
func (w *waiter) completed(e event.Event) (llm.ToolCall, bool) {
	if !w.view.live || w.quiet || w.call.ChildActivity == nil ||
		e.Type != event.TypeMessage || e.Message == nil || e.Message.Role != llm.Tool {
		return llm.ToolCall{}, false
	}
	for _, c := range w.view.state.OpenCalls() {
		if c.ID == e.Message.ToolCallID {
			return c, true
		}
	}
	return llm.ToolCall{}, false
}
