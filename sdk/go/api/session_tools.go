package api

import (
	"time"

	"github.com/cirocosta/ev/sdk/go/event"
)

// SessionQuery is account-authenticated transport, not a model-callable schema.
// Only the native harness supplies mail provenance and runs access policy.
type SessionQuery struct {
	Action string               `json:"action"`
	Target event.SessionAddress `json:"target"`
	After  uint64               `json:"after"`
	Limit  int                  `json:"limit"`
	Mail   *event.Mail          `json:"mail,omitzero"`
}

// PeerChild is a bounded relationship edge without the task body.
type PeerChild struct {
	Session string `json:"session"`
	Call    string `json:"call"`
	Machine string `json:"machine,omitzero"`
}

// PeerSession is the passive, public identity/status projection.
type PeerSession struct {
	event.SessionAddress
	Title    string        `json:"title"`
	Cwd      string        `json:"cwd"`
	Status   string        `json:"status"`
	Loaded   bool          `json:"loaded"`
	Parent   *event.Parent `json:"parent,omitzero"`
	Children []PeerChild   `json:"children,omitzero"`
	LastSeq  uint64        `json:"last_seq"`
	Approval bool          `json:"approval"`
	Question bool          `json:"question"`
}

// PublicRecord deliberately excludes reasoning, raw Facts, and replay payloads.
type PublicRecord struct {
	Ref       event.EvidenceRef `json:"ref"`
	Time      time.Time         `json:"time"`
	Role      string            `json:"role"`
	Origin    string            `json:"origin"`
	Tool      string            `json:"tool,omitzero"`
	Text      string            `json:"text"`
	Failed    bool              `json:"failed,omitzero"`
	Truncated bool              `json:"truncated,omitzero"`
}

// SessionReceipt distinguishes acceptance from consumption and execution.
type SessionReceipt struct {
	Recipient event.SessionAddress `json:"recipient"`
	ID        string               `json:"id"`
	Status    string               `json:"status"`
	Duplicate bool                 `json:"duplicate,omitzero"`
	Error     string               `json:"error,omitzero"`
}

// SessionSendReply preserves every recipient outcome, including partial failure.
type SessionSendReply struct {
	Receipts []SessionReceipt `json:"receipts"`
}

// SessionReply is a finite page or one durable receipt.
type SessionReply struct {
	Via       string          `json:"via,omitzero"`
	Mail      *event.Mail     `json:"mail,omitempty"`
	Machine   string          `json:"machine"`
	Sessions  []PeerSession   `json:"sessions,omitempty"`
	Records   []PublicRecord  `json:"records,omitempty"`
	Receipt   *SessionReceipt `json:"receipt,omitempty"`
	NextAfter uint64          `json:"next_after"`
	More      bool            `json:"has_more"`
}
