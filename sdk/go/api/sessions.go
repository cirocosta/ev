package api

import (
	"time"

	"github.com/cirocosta/ev/sdk/go/event"
)

// SessionInfo summarizes a session for listings.
type SessionInfo struct {
	Aside        *event.Aside         `json:"aside,omitzero"`
	Review       *event.ArchiveReview `json:"review,omitzero"`
	Archive      *event.Archive       `json:"archive,omitzero"`
	General      bool                 `json:"general,omitzero"`
	AsideClosing bool                 `json:"aside_closing,omitzero"`
	Fork         *event.Fork          `json:"fork,omitzero"`
	// Workspace is the immutable managed intent; Provisioning is folded progress.
	Discovery    *event.DiscoveryContext `json:"discovery,omitzero"`
	Workspace    *event.WorkspaceIntent  `json:"workspace,omitzero"`
	Provisioning *event.WorkspaceState   `json:"provisioning,omitzero"`
	ID           string                  `json:"id"`
	Cwd          string                  `json:"cwd"`
	// Title is the title a person set, else the start of the first input;
	// a client that shows labels prefers Meta, then Label, then Title.
	Title  string `json:"title"`
	Status string `json:"status"`
	// Created is the immutable session event's time.
	Created time.Time `json:"created,omitzero"`
	// Updated is the time of the last event, edits of Meta aside.
	Updated    time.Time `json:"updated"`
	Controller string    `json:"controller,omitzero"`
	// Meta is the title and description people set, nil when neither is.
	Meta *event.Meta `json:"meta,omitzero"`
	// Shells counts running background commands.
	Shells int `json:"shells,omitzero"`
	// Parent links a subagent's session to the session that started it.
	Parent *event.Parent `json:"parent,omitzero"`
	// Repo names the origin remote of the checkout at Cwd, such as
	// github.com/cirocosta/ev; the server fills it when listing.
	Repo string `json:"repo,omitzero"`
	// Label is what the label routine last wrote of the session; the
	// server fills it when listing.
	Label *event.Label `json:"label,omitzero"`
	// Plan is the progress of the session's latest plan, nil before one.
	Plan *PlanProgress `json:"plan,omitzero"`
	// Model and Effort are the settings of the next turn.
	Model  string `json:"model,omitzero"`
	Effort string `json:"effort,omitzero"`
	// Turn is the running turn's id, which an interrupt names; Activity
	// says what it does, and Started when it started.
	Turn     string    `json:"turn,omitzero"`
	Activity string    `json:"activity,omitzero"`
	Started  time.Time `json:"started,omitzero"`
	// Ended is how the last finished turn ended, nil before one ends.
	Ended *Ended `json:"ended,omitzero"`
	// Approval and Question wait for the reader, so that a listing can
	// show and answer them.
	Approval *PendingApproval `json:"approval,omitzero"`
	Question *event.Question  `json:"question,omitzero"`
	// Routine names the routine of the user that started the session.
	Routine *event.RoutineRun `json:"routine,omitzero"`
	// WorkflowPending fences a committed dispatch whose first input is missing.
	WorkflowPending bool `json:"workflow_pending,omitzero"`
	// Goal is the session's goal, with "auditing" as its status while
	// Jev judges its last turn.
	Goal *event.GoalState `json:"goal,omitzero"`
	// Watchers counts the clients that follow the session now.
	Watchers int `json:"watchers,omitzero"`
	// Jev is the last completion audit of the session's last turn, or
	// a verdict of "checking" while it waits for one; the server fills
	// it when listing.
	Jev *event.Verdict `json:"jev,omitzero"`
}

// Session statuses.
const (
	StatusIdle     = "idle"
	StatusRunning  = "running"
	StatusApproval = "approval"
	StatusQuestion = "question"
	StatusClosed   = "closed"
)

// Waiting reports whether status waits for the reader.
func Waiting(status string) bool { return status == StatusApproval || status == StatusQuestion }
