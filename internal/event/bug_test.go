package event

import (
	"reflect"
	"testing"
	"time"
)

func bugState(t *testing.T) (State, BugReportChange) {
	t.Helper()
	var s State
	for _, e := range []Event{{Seq: 1, Time: time.Now(), Type: TypeSession, Session: &Session{ID: "11111111111111111111111111111111"}}, {Seq: 2, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}}} {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	request := BugRequest{
		Summary:  "Output disappeared",
		Expected: "Keep output",
		Actual:   "Output was empty",
	}
	settings := Settings{Provider: "fixture", Model: "fixture"}
	return s, BugReportChange{
		Action:   "queue",
		ID:       BugReportID(s.Session.ID, request),
		Request:  &request,
		Settings: &settings,
		Turn:     "turn",
		Call:     "call",
		Through:  2,
		Build:    "build-a",
	}
}

func TestBugReportFoldRejectsInvalidTransitionsWithoutMutation(t *testing.T) {
	s, queued := bugState(t)
	appendChange := func(c BugReportChange) {
		t.Helper()
		if err := s.Apply(
			Event{Seq: s.LastSeq + 1, Time: time.Now(), Type: TypeBugReport, BugReport: &c},
		); err != nil {
			t.Fatal(err)
		}
	}
	invalid := queued
	invalid.Through = 999
	before := s
	if err := s.Apply(
		Event{Seq: 3, Type: TypeBugReport, BugReport: &invalid},
	); err == nil ||
		!reflect.DeepEqual(s, before) {
		t.Fatal("invalid boundary changed state")
	}
	appendChange(queued)
	finding := BugFinding{
		Disposition: "report",
		Title:       "tool: output disappears",
		Summary:     "Recorded ev output disappears.",
		Expected:    "Keep output",
		Actual:      "Output disappears",
		Evidence:    []BugEvidence{{Seq: 2, Quote: "output"}},
	}
	before = s
	if err := s.Apply(
		Event{
			Seq:  4,
			Type: TypeBugReport,
			BugReport: &BugReportChange{
				Action: "submitted",
				ID:     queued.ID,
				URL:    "https://github.com/cirocosta/ev/issues/1",
			},
		},
	); err == nil ||
		!reflect.DeepEqual(s, before) {
		t.Fatal("premature submission changed state")
	}
	appendChange(BugReportChange{Action: "ready", ID: queued.ID, Finding: &finding})
	appendChange(BugReportChange{Action: "publishing", ID: queued.ID})
	appendChange(BugReportChange{Action: "error", ID: queued.ID, Error: "outcome uncertain"})
	r, _ := s.BugReport(queued.ID)
	if r.Phase != "publishing" || !r.Pending() || r.Status().Status != "publishing" ||
		r.Status().Error == "" {
		t.Fatalf("lost publication uncertainty: %+v", r)
	}
	appendChange(
		BugReportChange{
			Action: "submitted",
			ID:     queued.ID,
			URL:    "https://github.com/cirocosta/ev/issues/1",
		},
	)
	r, _ = s.BugReport(queued.ID)
	if r.Pending() || r.URL == "" || r.Build != "build-a" || r.Error != "" {
		t.Fatalf("report=%+v", r)
	}
}

func TestBugReportIDNormalizesWhitespaceAndBindsSource(t *testing.T) {
	r := BugRequest{Summary: "s", Expected: "e", Actual: "a"}
	same := r
	same.Summary = " s "
	if BugReportID("one", r) != BugReportID("one", same) ||
		BugReportID("one", r) == BugReportID("two", r) {
		t.Fatal("invalid report identity")
	}
}
