package event

import "testing"

func TestPlanningFold(t *testing.T) {
	var s State
	if s.Planning != nil {
		t.Fatal("initial mode")
	}
	s.Session.ID = "session-id"
	if err := s.applyPlanning(Event{}); err == nil {
		t.Fatal("accepted missing payload")
	}
	for _, enabled := range []bool{true, true, false, false} {
		if err := s.applyPlanning(
			Event{Planning: &PlanningChange{Enabled: enabled, Client: "controller"}},
		); err != nil {
			t.Fatal(err)
		}
		if s.Planning.Enabled != enabled || s.Planning.Path != ".ev.local/plans/session-id.md" {
			t.Fatalf("state: %+v", s.Planning)
		}
	}
	if retainForkEvent(Event{Type: TypePlanning}, nil) {
		t.Fatal("fork retained planning")
	}
}
