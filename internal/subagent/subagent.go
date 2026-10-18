// Package subagent runs subagent tasks as child sessions of an ev server:
// the local one over its socket, or another machine's over the tailnet.
// The runner is an ordinary client of that server: it creates the child,
// submits the task, follows the child's events without taking control, and
// returns the child's final answer.
package subagent

import (
	"context"
	"errors"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/tool"
)

// Limits of one call; variables so that tests can shorten them.
var (
	// silenceLimit is how long the child's server may stay unreachable.
	silenceLimit = 2 * time.Minute
	// callLimit is how long one call waits for the child.
	callLimit = 30 * time.Minute
	// statusEvery is how often the parent's status row is updated.
	statusEvery = 5 * time.Second
)

// interruptWait is how long an interrupted call waits for the child's turn
// to end.
const interruptWait = 5 * time.Second

// maxAnswer bounds the child's answer in a result; longer answers keep
// their head and tail.
const maxAnswer = 16384

// Runner runs subagents for the sessions of one server.
type Runner struct {
	socket string

	mu sync.Mutex
	// waiting counts the calls that wait, per parent session, for the
	// status row.
	waiting map[string]int
}

var _ tool.Subagents = (*Runner)(nil)

// New returns a runner that reaches the local server on socket.
func New(socket string) *Runner {
	return &Runner{socket: socket, waiting: make(map[string]int)}
}

// Run starts the task of request in a child session, or waits again on the
// child request.Session names, and returns the child's answer. The result
// fails on every outcome but a turn that ended normally; once the child is
// known, its facts name it.
func (r *Runner) Run(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) tool.Result {
	t, err := r.target(ctx, call, request)
	if err != nil {
		return tool.Result{Text: err.Error(), Failed: true}
	}
	w := &waiter{
		runner: r,
		target: t,
		call:   call,
		child:  request.Session,
	}
	if request.Session != "" {
		if w.child, err = t.resolve(ctx, call.Session, request.Session); err != nil {
			return tool.Result{Text: err.Error(), Failed: true}
		}
	} else {
		if ctx.Err() != nil {
			return tool.Result{
				Text:   "the subagent did not start: the turn was interrupted",
				Failed: true,
			}
		}
		w.child, w.text = event.ChildID(call.Session, call.ID), request.Task
		if err := t.start(ctx, call, request.Task, w.child); err != nil {
			return tool.Result{Text: err.Error(), Failed: true, Facts: w.facts()}
		}
	}
	w.task = event.TaskInputID(w.child)
	text, failed := w.run(ctx)
	return tool.Result{Text: text, Failed: failed, Facts: w.facts()}
}

// facts name the child, its machine when known, and how its awaited turn
// ended.
func (w *waiter) facts() *event.Facts {
	facts := &event.SubagentFacts{Child: w.child, Machine: w.target.machine}
	if !w.target.remote {
		facts.Machine = w.target.self
	}
	if w.view.ended && w.view.last != nil {
		facts.Status = w.view.last.status
	}
	return &event.Facts{Subagent: facts}
}

// span formats a duration in whole seconds, without zero tails: 2m14s,
// 30m.
func span(d time.Duration) string {
	s := d.Round(time.Second).String()
	for _, tail := range []string{"m0s", "h0m"} {
		if strings.HasSuffix(s, tail) {
			s = s[:len(s)-2]
		}
	}
	return s
}

// Errors that end a follow: the awaited turn ended, or the replay did.
var (
	errDone = errors.New("done")
	errLive = errors.New("live")
)

// Causes that end a wait early.
var (
	errUnreachable = errors.New("unreachable")
	errTimeout     = errors.New("timeout")
)
