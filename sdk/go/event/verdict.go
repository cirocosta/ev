package event

import "time"

// Verdict is what Jev, an independent completion auditor, decided about
// one turn that ended claiming its work done: whether the transcript
// shows the asked work complete. A routine writes verdicts; the log never
// holds them.
type Verdict struct {
	Provider string `json:"provider,omitzero"`
	// Turn is the audited turn and Ended when it ended.
	Turn  string    `json:"turn"`
	Ended time.Time `json:"ended"`
	// Verdict is VerdictVerified, VerdictNotDone, or VerdictUncertain;
	// in a listing, VerdictChecking while the audit has not run yet, or
	// VerdictUnavailable when it failed.
	Verdict string `json:"verdict"`
	// Reason says why in one short line, from Jev's choice and gap.
	Reason string `json:"reason,omitzero"`
	// Choice is Jev's answer (finish, continue, awaiting-user, blocked)
	// with its confidence and the whole distribution.
	Choice        string             `json:"choice,omitzero"`
	Confidence    float64            `json:"confidence,omitzero"`
	Probabilities map[string]float64 `json:"probabilities,omitzero"`
	// Gap names what is missing (none, unverified, incomplete, failing,
	// needs-user, unclear) with its confidence.
	Gap           string  `json:"gap,omitzero"`
	GapConfidence float64 `json:"gap_confidence,omitzero"`
	// Evidence describes what Jev read.
	Evidence *VerdictEvidence `json:"evidence,omitzero"`
	Model    string           `json:"model,omitzero"`
	Usage    *VerdictUsage    `json:"usage,omitzero"`
	// Time is when Jev answered.
	Time time.Time `json:"time,omitzero"`
}

// VerdictEvidence summarizes the transcript an audit sent: the objective
// it judged, how many messages and tool results it read, and whether
// some were left out or clipped.
type VerdictEvidence struct {
	Objective   string `json:"objective"`
	Updates     int    `json:"updates,omitzero"`
	Messages    int    `json:"messages"`
	ToolResults int    `json:"tool_results"`
	Truncated   bool   `json:"truncated,omitzero"`
}

// VerdictUsage counts the tokens of one audit.
type VerdictUsage struct {
	InputTokens  int64 `json:"input_tokens"`
	OutputTokens int64 `json:"output_tokens"`
}

// Verdicts.
const (
	VerdictVerified  = "verified"
	VerdictNotDone   = "not_done"
	VerdictUncertain = "uncertain"
	VerdictChecking  = "checking"
	// VerdictUnavailable says, in a listing, that Jev could not audit
	// the turn, with the error as the reason.
	VerdictUnavailable = "unavailable"
)
