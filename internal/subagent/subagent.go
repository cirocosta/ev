// Package subagent runs subagent tasks as child sessions of an ev server:
// the local one over its socket, or another machine's over the tailnet.
// The runner is an ordinary client of that server: it creates the child,
// submits the task, follows the child's events without taking control, and
// returns the child's final answer.
package subagent

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/tool"
)

// Limits of one call; variables so that tests can shorten them.
var (
	// silenceLimit is how long the child's server may stay unreachable.
	silenceLimit = 2 * time.Minute
	// callLimit is how long one call waits for the child.
	callLimit = 30 * time.Minute
	// interruptWait is how long an interrupted call waits for the child's
	// turn to end.
	interruptWait = 5 * time.Second
	// statusEvery is how often the parent's status row is updated.
	statusEvery = 5 * time.Second
)

// maxAnswer bounds the child's answer in a result; longer answers keep
// their head and tail.
const maxAnswer = 16384

// Runner runs subagents for the sessions of one server.
type Runner struct {
	socket string
}

var _ tool.Subagents = (*Runner)(nil)

// New returns a runner that reaches the local server on socket.
func New(socket string) *Runner {
	return &Runner{socket: socket}
}

// Run starts the task of request in a child session, or waits again on the
// child request.Session names, and returns the child's answer. failed
// reports every outcome but a turn that ended normally.
func (r *Runner) Run(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) (string, bool) {
	t, err := r.target(ctx, call, request)
	if err != nil {
		return err.Error(), true
	}
	w := &waiter{target: t, call: call, child: request.Session, again: request.Session != ""}
	if w.again {
		if !event.ValidID(w.child) {
			return fmt.Sprintf("%s is not a subagent of this session", w.child), true
		}
	} else {
		if ctx.Err() != nil {
			return "the subagent did not start: the turn was interrupted", true
		}
		w.child = event.ChildID(call.Session, call.ID)
		if err := t.start(ctx, call, request.Task, w.child); err != nil {
			return err.Error(), true
		}
	}
	w.task = event.TaskInputID(w.child)
	return w.run(ctx)
}

// short is the prefix of a session id that the terminal shows.
func short(id string) string {
	return id[:min(12, len(id))]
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

// capAnswer keeps the head and tail of text longer than maxAnswer, cut at
// rune boundaries.
func capAnswer(text string) string {
	if len(text) <= maxAnswer {
		return text
	}
	half := (maxAnswer - 64) / 2
	head, tail := half, len(text)-half
	for head > 0 && !utf8.RuneStart(text[head]) {
		head--
	}
	for tail < len(text) && !utf8.RuneStart(text[tail]) {
		tail++
	}
	return fmt.Sprintf("%s\n[%d bytes omitted]\n%s", text[:head], tail-head, text[tail:])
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

// refused reports whether the server refused a request with code.
func refused(err error, code string) bool {
	var e *client.Error
	return errors.As(err, &e) && e.Code == code
}
