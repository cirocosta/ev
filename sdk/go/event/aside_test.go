package event

import "testing"

func TestAsideClosingFold(t *testing.T) {
	var s State
	h := Session{
		ID:    NewID(),
		Fork:  &Fork{Session: NewID(), Seq: 3},
		Aside: &Aside{Policy: "fixed", RequestHash: "hash"},
	}
	for _, e := range []Event{{Seq: 1, Type: TypeSession, Session: &h}, {Seq: 2, Type: TypeAsideClose}} {
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	for _, e := range []Event{
		{Type: TypeInput, Input: &Input{ID: NewID(), Mode: Queue, Text: "late"}},
		{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "late"}},
		{Type: TypeSettings, Settings: &Change{Model: "other"}},
		{Type: TypeGoal},
	} {
		e.Seq = 3
		if err := s.Apply(e); err == nil {
			t.Fatalf("accepted %s after close intent", e.Type)
		}
		if s.LastSeq != 2 {
			t.Fatal("rejected event changed state")
		}
	}
	if err := s.Apply(Event{Seq: 3, Type: TypeClose}); err != nil {
		t.Fatal(err)
	}
	if err := s.Apply(
		Event{Seq: 4, Type: TypeArchive, Archive: &Archive{Complete: true}},
	); err != nil {
		t.Fatal(err)
	}
}

func TestAsideRejectsExecutableHeader(t *testing.T) {
	var s State
	if err := s.Apply(
		Event{
			Seq:  1,
			Type: TypeSession,
			Session: &Session{
				ID:    NewID(),
				Cwd:   "/tmp",
				Aside: &Aside{Policy: "fixed", RequestHash: "hash"},
			},
		},
	); err == nil {
		t.Fatal("accepted executable aside")
	}
}

func TestAsideRejectsLiveCompanionEvents(t *testing.T) {
	var s State
	h := Session{
		ID: NewID(), Fork: &Fork{Session: NewID(), Seq: 3},
		Aside: &Aside{Policy: "fixed", RequestHash: "hash"},
	}
	if err := s.Apply(Event{Seq: 1, Type: TypeSession, Session: &h}); err != nil {
		t.Fatal(err)
	}
	for _, kind := range []string{TypeObservation, TypeCompanionExchange, TypeCompanionBoundary} {
		if err := s.Apply(Event{Seq: 2, Type: kind}); err == nil {
			t.Fatalf("aside accepted %s", kind)
		}
		if s.LastSeq != 1 || s.Label != nil {
			t.Fatal("rejected live event mutated fixed context")
		}
	}
	h.Companion = &Companion{Root: NewID()}
	var mixed State
	if err := mixed.Apply(Event{Seq: 1, Type: TypeSession, Session: &h}); err == nil {
		t.Fatal("accepted mixed recorded aside and persistent companion roles")
	}
}
