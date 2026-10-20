// Package subagent runs subagent tasks as child sessions of an ev server:
// the local one over its socket, or another machine's over the tailnet.
// The runner is an ordinary client of that server: it creates the child,
// submits the task, follows the child's events without taking control, and
// returns the child's final answer.
package subagent

import (
	"errors"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/kube"
	"github.com/cirocosta/ev/internal/llm"
)

// Limits of one observation; variables so that tests can shorten them.
var (
	// silenceLimit is how long the child's server may stay unreachable.
	silenceLimit = 2 * time.Minute
	// callLimit is how long one observation waits for the child.
	callLimit = 30 * time.Minute
)

// maxAnswer bounds the child's answer in a result; longer answers keep
// their head and tail.
const maxAnswer = 16384

// Runner runs subagents for the sessions of one server.
type Runner struct {
	socket     string
	Kubernetes *kube.Cluster
	Inference  llm.Provider
}

// New returns a runner that reaches the local server on socket.
func New(socket string) *Runner {
	return &Runner{socket: socket}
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
