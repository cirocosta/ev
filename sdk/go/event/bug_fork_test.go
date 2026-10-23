package event

import (
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestForkOmitsBugReportLifecycle(t *testing.T) {
	s, queued := bugState(t)
	finding := BugFinding{
		Disposition: "report",
		Title:       "tool: output disappears",
		Summary:     "Recorded ev output disappears.",
		Expected:    "Keep output",
		Actual:      "Output disappears",
		Evidence:    []BugEvidence{{Seq: 2, Quote: "output"}},
	}
	changes := []BugReportChange{
		queued,
		{Action: "ready", ID: queued.ID, Finding: &finding},
		{Action: "publishing", ID: queued.ID},
		{Action: "error", ID: queued.ID, Error: "outcome uncertain"},
		{Action: "submitted", ID: queued.ID, URL: "https://github.com/cirocosta/ev/issues/1"},
	}
	events := []Event{
		{Seq: 1, Type: TypeSession, Session: &s.Session},
		{Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
	}
	for _, change := range changes {
		events = append(events, Event{
			Seq: uint64(len(events) + 1), Type: TypeBugReport, BugReport: &change,
		})
		t.Run(change.Action, func(t *testing.T) {
			seq := uint64(len(events) + 1)
			source := append(events[:len(events):len(events)], Event{
				Seq: seq, Type: TypeMessage,
				Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "continuing"}},
			})
			fork, err := ForkEvents(source, NewID(), seq)
			if err != nil {
				t.Fatal(err)
			}
			var state State
			for _, e := range fork {
				if err := state.Apply(e); err != nil {
					t.Fatal(err)
				}
			}
			if len(state.BugReports) != 0 || len(state.Messages) != 1 ||
				state.Messages[0].Text != "continuing" || state.Turn != "" {
				t.Fatalf("fork inherited source work or lost conversation: %+v", state)
			}
		})
	}
}
