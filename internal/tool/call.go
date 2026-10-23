package tool

import (
	"context"

	"github.com/cirocosta/ev/internal/browser"
	"github.com/cirocosta/ev/internal/computer"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// SubagentTool and MachinesTool name the tools that start subagents and
// list the machines they can run on.
const (
	SubagentTool = "subagent"
	MachinesTool = "machines"
)

// Call describes the tool call being run and the session it runs in. The
// session sets Session, Turn, Dir, Permissions, Env, ChildActivity, Ask,
// SessionFacts, and Project on its turn's context; the agent loop adds ID
// and Approve for each call.
type Call struct {
	// Computer owns transient native window handles for the session.
	Computer *computer.Computer
	// Browser is the session-owned, initially inactive browser.
	Browser *browser.Browser
	// PutBlob stores image bytes in the session blob store; nil when unavailable.
	PutBlob      func([]byte) (llm.Attachment, error)
	ChildStarted func(event.SubagentFacts) error
	ID           string
	Session      string
	Turn         string
	Dir          string
	Permissions  string
	Env          []string
	Approve      func(ctx context.Context, effect string) (bool, error)
	// Confirm requires a fresh human decision even in full-access.
	Confirm       func(context.Context, llm.ToolCall, string) (bool, error)
	ChildActivity func(event.Event)
	// Ask shows questions of call id to the reader and waits for one reply
	// per question; nil when no one can answer.
	Ask func(ctx context.Context, id string, queries []event.Query) ([]event.Reply, error)
	// SessionFacts returns the session's own facts that are not
	// forgotten; nil when the session keeps no memory.
	SessionFacts func() []event.Fact
	// Project is the project key of the session's directory, empty
	// outside a checkout with an origin.
	Project string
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
