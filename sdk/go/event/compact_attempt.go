package event

import (
	"errors"
	"time"
)

// CompactAttempt records a compaction request without its input or partial
// output. Started identifies the compaction operation within Turn. A started
// record without a finished record has an unknown outcome, including on replay.
type CompactAttempt struct {
	Implementation string    `json:"implementation,omitzero"`
	Turn           string    `json:"turn"`
	Started        time.Time `json:"started"`
	Attempt        int       `json:"attempt"`
	Phase          string    `json:"phase"`
	TimeoutMS      int64     `json:"timeout_ms"`
	Call           ModelCall `json:"call"`
	Error          string    `json:"error,omitzero"`
	RetryAt        time.Time `json:"retry_at,omitzero"`
}

// applyCompactAttempt validates diagnostics but leaves the conversation and
// compaction boundary alone. The event log itself retains the attempt history.
func (s *State) applyCompactAttempt(e Event) error {
	a := e.CompactAttempt
	if a == nil || s.Turn == "" || a.Turn != s.Turn {
		return errors.New("compaction attempt outside its turn")
	}
	return a.validate()
}

func (a CompactAttempt) validate() error {
	if a.Started.IsZero() || a.Call.Start.Before(a.Started) || a.Attempt < 1 || a.TimeoutMS <= 0 {
		return errors.New(
			"compaction attempt needs operation start, request start, attempt and timeout",
		)
	}
	if a.Call.DurationMS < 0 || a.Call.FirstOutputMS < 0 {
		return errors.New("compaction attempt has negative timing")
	}
	return a.validateOutcome()
}

func (a CompactAttempt) validateOutcome() error {
	switch a.Phase {
	case "started":
		if a.Error != "" || !a.RetryAt.IsZero() || a.Call != (ModelCall{Start: a.Call.Start}) {
			return errors.New("started compaction attempt cannot have an outcome")
		}
	case "finished":
		if !a.RetryAt.IsZero() && a.Error == "" {
			return errors.New("compaction retry needs an error")
		}
	default:
		return errors.New("compaction attempt phase must be started or finished")
	}
	return nil
}
