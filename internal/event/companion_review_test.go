package event

import "testing"

func TestObservationSourceOperationalEvidence(t *testing.T) {
	for _, kind := range []string{TypeInput, TypeMessage, TypeTurnStart, TypeTurnEnd, TypeApproval, TypeQuestion, TypeAnswer, TypeDecision, TypeDiscard} {
		if !ObservationSource(Event{Type: kind}) {
			t.Errorf("missing %s", kind)
		}
	}
	for _, kind := range []string{TypeObservation, TypeSession, TypeGoal, TypePlanning} {
		if ObservationSource(Event{Type: kind}) {
			t.Errorf("unsafe %s", kind)
		}
	}
}
