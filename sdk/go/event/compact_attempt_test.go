package event

import (
	"encoding/json"
	"reflect"
	"testing"
	"time"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func compactAttemptFixture() CompactAttempt {
	started := time.Date(2026, 10, 21, 12, 0, 0, 0, time.UTC)
	return CompactAttempt{
		Turn:      "turn",
		Started:   started,
		Attempt:   1,
		Phase:     "started",
		TimeoutMS: 1000,
		Call:      ModelCall{Start: started},
	}
}

func compactAttemptState(t *testing.T) *State {
	t.Helper()
	return fold(t, start(), Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		message(llm.Message{Role: llm.User, Text: "earlier"}, ""),
		message(llm.Message{Role: llm.Assistant, Text: "retained"}, ""),
		Event{Type: TypeCompact, Compact: &Compact{Summary: "existing summary", Start: 1}})
}

func TestCompactAttemptReplayPreservesConversation(t *testing.T) {
	s := compactAttemptState(t)
	before := *s
	conversation := s.Conversation()
	for _, phase := range []string{"started", "finished"} {
		a := compactAttemptFixture()
		a.Phase = phase
		if phase == "finished" {
			a.Call.DurationMS = 25
			a.Error = "temporary failure"
			a.RetryAt = a.Started.Add(time.Second)
		}
		e := Event{Seq: s.LastSeq + 1, Type: TypeCompactAttempt, CompactAttempt: &a}
		data, err := json.Marshal(e)
		if err != nil {
			t.Fatal(err)
		}
		var replay Event
		if err := json.Unmarshal(data, &replay); err != nil {
			t.Fatal(err)
		}
		if !reflect.DeepEqual(e, replay) {
			t.Fatalf("diagnostics changed on replay: %s", data)
		}
		if err := s.Apply(replay); err != nil {
			t.Fatal(err)
		}
	}
	before.LastSeq = s.LastSeq
	if !reflect.DeepEqual(before, *s) || !reflect.DeepEqual(conversation, s.Conversation()) {
		t.Fatal("diagnostic replay changed folded state beyond sequence")
	}
}

func TestCompactAttemptRejectsMalformedPayload(t *testing.T) {
	cases := map[string]func(*CompactAttempt){
		"wrong turn":               func(a *CompactAttempt) { a.Turn = "other" },
		"missing operation":        func(a *CompactAttempt) { a.Started = time.Time{} },
		"missing request":          func(a *CompactAttempt) { a.Call.Start = time.Time{} },
		"request before operation": func(a *CompactAttempt) { a.Call.Start = a.Started.Add(-time.Second) },
		"zero attempt":             func(a *CompactAttempt) { a.Attempt = 0 },
		"negative attempt":         func(a *CompactAttempt) { a.Attempt = -1 },
		"zero timeout":             func(a *CompactAttempt) { a.TimeoutMS = 0 },
		"negative timeout":         func(a *CompactAttempt) { a.TimeoutMS = -1 },
		"unknown phase":            func(a *CompactAttempt) { a.Phase = "retrying" },
		"negative duration":        func(a *CompactAttempt) { a.Call.DurationMS = -1 },
		"negative first output":    func(a *CompactAttempt) { a.Call.FirstOutputMS = -1 },
		"started error":            func(a *CompactAttempt) { a.Error = "failure" },
		"started retry":            func(a *CompactAttempt) { a.RetryAt = a.Started.Add(time.Second) },
		"started duration":         func(a *CompactAttempt) { a.Call.DurationMS = 1 },
		"retry without error":      func(a *CompactAttempt) { a.Phase = "finished"; a.RetryAt = a.Started.Add(time.Second) },
	}
	for name, mutate := range cases {
		t.Run(name, func(t *testing.T) {
			s := compactAttemptState(t)
			before := *s
			a := compactAttemptFixture()
			mutate(&a)
			if err := s.Apply(
				Event{Seq: s.LastSeq + 1, Type: TypeCompactAttempt, CompactAttempt: &a},
			); err == nil {
				t.Fatal("accepted malformed diagnostics")
			}
			if !reflect.DeepEqual(before, *s) {
				t.Fatal("rejected diagnostics changed state")
			}
		})
	}
	for _, active := range []bool{false, true} {
		s := fold(t, start())
		if active {
			s = compactAttemptState(t)
		}
		before := *s
		var payload *CompactAttempt
		if !active {
			a := compactAttemptFixture()
			payload = &a
		}
		if err := s.Apply(
			Event{Seq: s.LastSeq + 1, Type: TypeCompactAttempt, CompactAttempt: payload},
		); err == nil {
			t.Fatal("accepted missing payload or inactive turn")
		}
		if !reflect.DeepEqual(before, *s) {
			t.Fatal("rejection changed state")
		}
	}
}

func TestCompactAttemptLoneStartAllowsInterruptedTurn(t *testing.T) {
	s := compactAttemptState(t)
	a := compactAttemptFixture()
	for _, e := range []Event{
		{Type: TypeCompactAttempt, CompactAttempt: &a},
		{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "turn", Status: Interrupted}},
	} {
		e.Seq = s.LastSeq + 1
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if s.Turn != "" || s.Ended.Status != Interrupted || s.Compact.Summary != "existing summary" {
		t.Fatalf("state=%+v", s)
	}
}
