package event

import "time"

// WorkflowSource is the observed source version that caused a run.
type WorkflowSource struct {
	Kind    string    `json:"kind"`
	ID      string    `json:"id"`
	Version string    `json:"version"`
	Title   string    `json:"title"`
	URL     string    `json:"url,omitzero"`
	Summary string    `json:"summary,omitzero"`
	Labels  []string  `json:"labels,omitzero"`
	Time    time.Time `json:"time"`
	Record  string    `json:"record,omitzero"`
}
