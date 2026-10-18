// Package event defines the events of a session and the fold that turns a
// log of them into state. A session is its log: the server and every
// client apply the same events with the same fold.
package event

import (
	"errors"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// Persisted event types.
const (
	TypeSession   = "session"
	TypeInput     = "input"
	TypeDiscard   = "discard"
	TypeTurnStart = "turn.start"
	TypeMessage   = "message"
	TypeApproval  = "approval"
	TypeDecision  = "decision"
	TypeTurnEnd   = "turn.end"
	TypeCompact   = "compact"
	TypeClose     = "close"
)

// Live-only frame types. They have no sequence number and are never
// persisted; a client may miss them.
const (
	TypeChildActivity = "child.activity"
	TypeStatus        = "status"
	TypeLive          = "live"
	TypeControl       = "control"
	TypePing          = "ping"
)

// Input delivery modes.
const (
	// Steer delivers input to the running turn at its next step.
	Steer = "steer"
	// Queue delivers input as a later turn.
	Queue = "queue"
)

// Turn end statuses.
const (
	Done        = "done"
	Interrupted = "interrupted"
	Failed      = "error"
)

// Permission modes.
const (
	FullAccess = "full-access"
	Ask        = "ask"
)

// ValidPermissions reports whether p names a permission mode.
func ValidPermissions(p string) bool {
	return p == FullAccess || p == Ask
}

// Event is one entry of a session log, or a live frame when Seq is zero.
// Exactly one payload field is set, matching Type.
type Event struct {
	Seq  uint64    `json:"seq,omitzero"`
	Time time.Time `json:"time"`
	Type string    `json:"type"`

	Session   *Session   `json:"session,omitzero"`
	Input     *Input     `json:"input,omitzero"`
	Discard   *Discard   `json:"discard,omitzero"`
	TurnStart *TurnStart `json:"turn_start,omitzero"`
	Message   *Message   `json:"message,omitzero"`
	Approval  *Approval  `json:"approval,omitzero"`
	Decision  *Decision  `json:"decision,omitzero"`
	TurnEnd   *TurnEnd   `json:"turn_end,omitzero"`
	Compact   *Compact   `json:"compact,omitzero"`

	ChildActivity *ChildActivity `json:"child_activity,omitzero"`
	Status        *Status        `json:"status,omitzero"`
	Live          *Live          `json:"live,omitzero"`
	Control       *Control       `json:"control,omitzero"`
}

// Session starts a log.
type Session struct {
	ID  string `json:"id"`
	Cwd string `json:"cwd"`
	// Instructions are the project instructions read when the session
	// started, so that a resumed session sees the same ones.
	Instructions string   `json:"instructions,omitzero"`
	Settings     Settings `json:"settings"`
	// Parent links a subagent's session to the session that started it.
	Parent *Parent `json:"parent,omitzero"`
}

// Parent links a child session to the session and tool call that started
// it.
type Parent struct {
	// Session is the parent's session id.
	Session string `json:"session"`
	// Machine is the parent's tailnet machine, empty when unknown.
	Machine string `json:"machine,omitzero"`
	// Call is the id of the parent's tool call.
	Call string `json:"call"`
}

// Check accepts a nil parent, or one with a session id and a call id.
func (p *Parent) Check() error {
	if p != nil && (!ValidID(p.Session) || p.Call == "") {
		return errors.New(
			"a parent needs a session id of 32 lowercase hex characters and a call id",
		)
	}
	return nil
}

// Settings selects the model and how tools are approved.
type Settings struct {
	Model       string `json:"model"`
	Effort      string `json:"effort,omitzero"`
	Permissions string `json:"permissions"`
}

// Input is text a client submitted. ID is chosen by the client, so that a
// retried submission is recognized.
type Input struct {
	ID   string `json:"id"`
	Text string `json:"text"`
	Mode string `json:"mode"`
}

// Discard drops queued input that will not run.
type Discard struct {
	Input  string `json:"input"`
	Reason string `json:"reason"`
}

// TurnStart opens a turn.
type TurnStart struct {
	ID string `json:"id"`
}

// Message is one conversation message. A user message names the input it
// delivered. A tool message reports whether the tool failed.
type Message struct {
	llm.Message
	Input       string `json:"input,omitzero"`
	Failed      bool   `json:"failed,omitzero"`
	Interrupted bool   `json:"interrupted,omitzero"`
}

// Label describes a session in a few words, written by a routine that
// reads its log: a title, what happened so far, and what is left.
type Label struct {
	Title   string `json:"title"`
	Summary string `json:"summary"`
	// State is one of LabelWorking, LabelWaiting, LabelDone, LabelBlocked.
	State string `json:"state"`
	// Next says what is left to do, empty when nothing is.
	Next string `json:"next,omitzero"`
}

// Label states.
const (
	LabelWorking = "working"
	LabelWaiting = "waiting"
	LabelDone    = "done"
	LabelBlocked = "blocked"
)

// Approval asks for a decision on one tool call.
type Approval struct {
	ID     string `json:"id"`
	CallID string `json:"call_id"`
	Tool   string `json:"tool"`
	Effect string `json:"effect"`
}

// Decision answers an approval.
type Decision struct {
	Approval string `json:"approval"`
	Approved bool   `json:"approved"`
	Reason   string `json:"reason,omitzero"`
}

// TurnEnd closes a turn.
type TurnEnd struct {
	ID     string    `json:"id"`
	Status string    `json:"status"`
	Error  string    `json:"error,omitzero"`
	Usage  llm.Usage `json:"usage"`
}

// Compact replaces the messages before Start with Summary in the model's
// context. The messages stay in the log.
type Compact struct {
	Summary string `json:"summary"`
	Start   int    `json:"start"`
}

// Status describes what a running turn is doing.
type Status struct {
	Activity string `json:"activity"`
}

// Live ends the replay of an attach and carries the in-memory state that
// no persisted event holds.
type Live struct {
	Status     Status `json:"status"`
	Controller string `json:"controller,omitzero"`
}

// Control names the client that controls the session.
type Control struct {
	Client string `json:"client"`
}

// ChildActivity is a bounded, live-only completion summary, never tool output.
type ChildActivity struct {
	Child   string `json:"child"`
	Machine string `json:"machine"`
	Tool    string `json:"tool"`
	Hint    string `json:"hint,omitzero"`
	Failed  bool   `json:"failed,omitzero"`
}
