// Package api defines ev HTTP request and response values.
package api

import (
	"time"

	"github.com/cirocosta/ev/sdk/go/event"
)

// Ended describes how a turn ended: event.Done, event.Interrupted, or
// event.Failed with its error.
type Ended struct {
	// Turn is the id of the turn that ended.
	Turn   string    `json:"turn,omitzero"`
	Time   time.Time `json:"time"`
	Status string    `json:"status"`
	Error  string    `json:"error,omitzero"`
}

// PendingApproval is a waiting approval and the arguments of its call in
// one line.
type PendingApproval struct {
	event.Approval
	Hint string `json:"hint,omitzero"`
}

// PlanProgress carries the ordered plan steps for listings, with summary
// fields retained for clients that do not display detailed steps.
type PlanProgress struct {
	Title   string       `json:"title"`
	Done    int          `json:"done"`
	Total   int          `json:"total"`
	Current string       `json:"current,omitzero"`
	Steps   []event.Step `json:"steps,omitzero"`
}
