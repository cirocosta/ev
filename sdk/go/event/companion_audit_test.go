package event

import "testing"

func TestCompanionAuditSourceAndLegacyReceipt(t *testing.T) {
	events := nestedPrefix()
	if ObservationSource(events[len(events)-1]) {
		t.Fatal("nested audit eligible for inference")
	}
	s := fold(t, events...)
	if s.SourceSeq() != 3 {
		t.Fatalf("audit advanced source cursor: %d", s.SourceSeq())
	}
	// old companions could acknowledge an audit boundary or cite it as evidence.
	// retain these receipts on replay without making new audit batches eligible.
	o := Observation{
		Companion: CompanionID(s.Session.ID),
		Exchange:  "legacy",
		Through:   4,
		Label:     Label{Title: "Observed", State: LabelWorking},
		Milestones: []Milestone{
			{ID: "legacy:0", Seq: 4, Time: events[3].Time, Title: "Legacy evidence"},
		},
	}
	if err := s.Apply(Event{Seq: 5, Type: TypeObservation, Observation: &o}); err != nil {
		t.Fatal("legacy receipt rejected:", err)
	}
	if s.Label.Through != 4 || s.SourceSeq() != 3 {
		t.Fatal("receipt or eligibility cursor changed")
	}
}
