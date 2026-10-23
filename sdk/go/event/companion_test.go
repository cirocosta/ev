package event

import (
	"testing"
	"time"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestObservationRejectsBlankHeadlines(t *testing.T) {
	if err := CheckObservationLabel(Label{Title: " \n\t ", State: LabelWorking}); err == nil {
		t.Fatal("accepted a visually empty generated title")
	}
}

func TestCompanionCannotExecute(t *testing.T) {
	var s State
	root := "11111111111111111111111111111111"
	if err := s.Apply(
		Event{
			Seq:     1,
			Type:    TypeSession,
			Session: &Session{ID: CompanionID(root), Companion: &Companion{Root: root}},
		},
	); err != nil {
		t.Fatal(err)
	}
	if err := s.Apply(
		Event{Seq: 2, Type: TypeInput, Input: &Input{ID: "work", Mode: Queue}},
	); err == nil {
		t.Fatal("companion accepted ordinary work")
	}
}

func TestObservationAtomicAndStableMilestones(t *testing.T) {
	var s State
	root := "11111111111111111111111111111111"
	at := time.Now().UTC()
	for _, e := range []Event{{Seq: 1, Type: TypeSession, Session: &Session{ID: root}}, {Seq: 2, Time: at, Type: TypeInput, Input: &Input{ID: "i", Mode: Queue}}} {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	o := Observation{
		Companion:  CompanionID(root),
		Exchange:   "one",
		Through:    2,
		Label:      Label{Title: "title", State: LabelWorking},
		Milestones: []Milestone{{ID: "one:0", Seq: 2, Time: at, Title: "started"}},
	}
	if err := s.Apply(Event{Seq: 3, Type: TypeObservation, Observation: &o}); err != nil {
		t.Fatal(err)
	}
	if s.Label.Through != 2 || len(s.Label.Timeline) != 1 {
		t.Fatalf("projection: %+v", s.Label)
	}
	bad := o
	bad.Base = 2
	bad.Through = 4
	bad.Exchange = "bad"
	if err := s.Apply(Event{Seq: 4, Type: TypeObservation, Observation: &bad}); err == nil {
		t.Fatal("accepted unrecorded coverage")
	}
	if s.LastSeq != 3 || s.Label.Through != 2 {
		t.Fatal("failed observation mutated state")
	}
	if err := s.Apply(Event{Seq: 4, Type: TypeObservation, Observation: &o}); err != nil {
		t.Fatal("idempotent publication:", err)
	}
	if len(s.Label.Timeline) != 1 {
		t.Fatal("duplicate milestone")
	}
}

func TestObservationAmendmentAndForkIsolation(t *testing.T) {
	root := "11111111111111111111111111111111"
	var s State
	now := time.Now().UTC()
	events := []Event{
		{Seq: 1, Time: now, Type: TypeSession, Session: &Session{ID: root}},
		{Seq: 2, Time: now, Type: TypeInput, Input: &Input{ID: "i", Mode: Queue}},
		{Seq: 3, Time: now, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		{
			Seq:     4,
			Time:    now,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.User, Text: "source"}, Input: "i"},
		},
	}
	o := Observation{
		Companion:  CompanionID(root),
		Exchange:   "first",
		Through:    4,
		Label:      Label{Title: "first", State: LabelWorking},
		Milestones: []Milestone{{ID: "first:0", Seq: 4, Time: now, Title: "started"}},
	}
	events = append(
		events,
		Event{Seq: 5, Time: now, Type: TypeObservation, Observation: &o},
		Event{
			Seq:     6,
			Time:    now,
			Type:    TypeMessage,
			Message: &Message{Message: llm.Message{Role: llm.Assistant, Text: "fixed"}},
		},
	)
	amend := Observation{
		Companion:  CompanionID(root),
		Exchange:   "second",
		Base:       4,
		Through:    6,
		Label:      Label{Title: "second", State: LabelDone},
		Milestones: []Milestone{{ID: "first:0", Seq: 6, Time: now, Title: "finished"}},
	}
	events = append(events, Event{Seq: 7, Time: now, Type: TypeObservation, Observation: &amend})
	for _, e := range events {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if len(s.Label.Timeline) != 1 || s.Label.Timeline[0].ID != "first:0" ||
		s.Label.Timeline[0].Title != "finished" {
		t.Fatalf("amendment lost identity: %+v", s.Label)
	}
	fork, err := ForkEvents(events, "22222222222222222222222222222222", 6)
	if err != nil {
		t.Fatal(err)
	}
	var target State
	for _, e := range fork {
		if err := target.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if target.Label != nil || target.Observation != nil {
		t.Fatal("fork copied observer source references")
	}
}

func TestCompanionRelationValidationAndImmutability(t *testing.T) {
	root := "11111111111111111111111111111111"
	relation := &Companion{Root: root}
	header := Session{ID: CompanionID(root), Companion: relation}
	var s State
	if err := s.Apply(Event{Seq: 1, Type: TypeSession, Session: &header}); err != nil {
		t.Fatal(err)
	}
	relation.Root = "mutated"
	if s.Session.Companion.Root != root {
		t.Fatal("relation aliases caller")
	}
	bad := header
	bad.Companion = &Companion{Root: root}
	bad.Instructions = "workspace instructions"
	var other State
	if err := other.Apply(Event{Seq: 1, Type: TypeSession, Session: &bad}); err == nil {
		t.Fatal("capability inheritance accepted")
	}
	for _, kind := range []string{TypeTurnStart, TypeSettings, TypeMessage, TypeObservation, TypeDelegation, TypeMemory, TypeVoice} {
		if err := s.Apply(Event{Seq: 2, Type: kind}); err == nil {
			t.Fatalf("companion accepted %s", kind)
		}
	}
}
