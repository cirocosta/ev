package event

import "testing"

func TestCompactionPausePreservesQueue(t *testing.T) {
	s := fold(
		t,
		start(),
		input("pending", Steer, "do not lose"),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		Event{
			Type:    TypeTurnEnd,
			TurnEnd: &TurnEnd{ID: "turn", Status: Failed, Reason: ReasonCompaction},
		},
	)
	if s.Paused != "turn" || len(s.Queue()) != 1 {
		t.Fatalf("pause=%q queue=%v", s.Paused, s.Queue())
	}
	e := input("human", Steer, "continue")
	e.Seq = s.LastSeq + 1
	if err := s.Apply(e); err != nil {
		t.Fatal(err)
	}
	if s.Paused != "" || len(s.Queue()) != 2 {
		t.Fatalf("pause=%q queue=%v", s.Paused, s.Queue())
	}
}

func TestCompactionPauseRejectsTurnStartUntilHumanInput(t *testing.T) {
	s := fold(
		t,
		start(),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "failed"}},
		Event{
			Type:    TypeTurnEnd,
			TurnEnd: &TurnEnd{ID: "failed", Status: Failed, Reason: ReasonCompaction},
		},
	)
	seq := s.LastSeq
	err := s.Apply(Event{Seq: seq + 1, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "automatic"}})
	if err == nil || s.LastSeq != seq || s.Paused != "failed" || s.Turn != "" {
		t.Fatalf("err=%v seq=%d pause=%q turn=%q", err, s.LastSeq, s.Paused, s.Turn)
	}
}

func TestUnknownEventTypesFoldAsNothing(t *testing.T) {
	var s State
	for _, e := range []Event{
		{Seq: 1, Type: TypeSession, Session: &Session{ID: "s"}},
		{Seq: 2, Type: "future.thing"},
		{Seq: 3, Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}},
	} {
		if err := s.Apply(e); err != nil {
			t.Fatalf("event %d: %v", e.Seq, err)
		}
	}
	if s.LastSeq != 3 || s.Turn != "t" {
		t.Fatalf("fold after an unknown event: seq %d, turn %q", s.LastSeq, s.Turn)
	}
	if Known("future.thing") || !Known(TypeTurnStart) {
		t.Fatal("Known misreports event types")
	}
}
