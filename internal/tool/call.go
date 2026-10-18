package tool

import (
	"context"

	"github.com/cirocosta/ev/internal/event"
)

// SubagentTool and MachinesTool name the tools that start subagents and
// list the machines they can run on.
const (
	SubagentTool = "subagent"
	MachinesTool = "machines"
)

// Call describes the tool call being run and the session it runs in. The
// session sets Session, Dir, Permissions, Env, and ChildActivity on its
// turn's context; the agent loop adds ID, Approve, and Activity for each
// call.
type Call struct {
	ID            string
	Session       string
	Dir           string
	Permissions   string
	Env           []string
	Approve       func(ctx context.Context, effect string) (bool, error)
	Activity      func(text string)
	ChildActivity func(event.Event)
}

type callKey struct{}

// WithCall returns a copy of ctx that carries call.
func WithCall(ctx context.Context, call Call) context.Context {
	return context.WithValue(ctx, callKey{}, call)
}

// CallFrom returns the call ctx carries, or a zero Call when it carries none.
func CallFrom(ctx context.Context) Call {
	call, _ := ctx.Value(callKey{}).(Call)
	return call
}
