package event

import (
	"encoding/json"
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func nestedIntent() Event {
	return Event{
		Type: TypeMessage,
		Message: &Message{
			ParentCall: "outer",
			Message: llm.Message{
				Role:      llm.Assistant,
				ToolCalls: []llm.ToolCall{{ID: "11111111111111111111111111111111", Name: "shell"}},
			},
		},
	}
}

func nestedPrefix() []Event {
	return []Event{
		start(),
		{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		message(
			llm.Message{
				Role:      llm.Assistant,
				ToolCalls: []llm.ToolCall{{ID: "outer", Name: "codemode"}},
			},
			"",
		),
		nestedIntent(),
	}
}

func TestNestedAuditRoundtripAndCompaction(t *testing.T) {
	events := nestedPrefix()
	events = append(
		events,
		Event{
			Type: TypeMessage,
			Message: &Message{
				ParentCall: "outer",
				Message: llm.Message{
					Role:       llm.Tool,
					ToolCallID: "11111111111111111111111111111111",
					Text:       "secret audit",
				},
				Facts: &Facts{Plan: &Plan{}},
			},
		},
		message(llm.Message{Role: llm.Tool, ToolCallID: "outer", Text: "answer"}, ""),
	)
	data, err := json.Marshal(events)
	if err != nil {
		t.Fatal(err)
	}
	var replay []Event
	if err = json.Unmarshal(data, &replay); err != nil {
		t.Fatal(err)
	}
	s := fold(t, replay...)
	if len(s.Messages) != 2 || len(s.ConversationFor("other", "model")) != 2 || s.Plan == nil {
		t.Fatalf("nested messages leaked or facts lost: %+v", s)
	}
	if err = s.Apply(
		Event{
			Seq:     s.LastSeq + 1,
			Type:    TypeCompact,
			Compact: &Compact{Start: 2, Summary: "summary"},
		},
	); err != nil {
		t.Fatal(err)
	}
	if len(s.Conversation()) != 1 {
		t.Fatal("compaction counted audit messages")
	}
	if s.ParentCall("11111111111111111111111111111111") != "outer" || len(s.OpenCalls()) != 0 {
		t.Fatal("lost nested provenance")
	}
}

func TestNestedAuditForkClosesInOrder(t *testing.T) {
	events := nestedPrefix()
	s := fold(t, events...)
	for i := range events {
		events[i].Seq = uint64(i + 1)
	}
	calls := s.OpenCalls()
	if len(calls) != 2 || calls[0].ID != "11111111111111111111111111111111" {
		t.Fatalf("open calls: %+v", calls)
	}
	fork, err := ForkEvents(events, NewID(), uint64(len(events)))
	if err != nil {
		t.Fatal(err)
	}
	state := fold(t, fork...)
	if len(state.Messages) != 2 || state.Turn != "" || len(state.OpenCalls()) != 0 {
		t.Fatalf("fork closure: %+v", state)
	}
	if fork[4].Message.ParentCall != "outer" {
		t.Fatal("fork lost marker")
	}
}

func TestNestedAuditRejectsInvalidMarkers(t *testing.T) {
	for _, kind := range []string{"unknown", "result", "duplicate", "recursive", "role", "missing", "noncanonical id"} {
		t.Run(kind, func(t *testing.T) {
			s := fold(t, nestedPrefix()...)
			e := nestedIntent()
			switch kind {
			case "unknown":
				e.Message.ParentCall = "absent"
			case "noncanonical id":
				e.Message.ToolCalls[0].ID = "provider-call"
			case "result":
				e.Message.Message = llm.Message{Role: llm.Tool, ToolCallID: "absent"}
			case "recursive":
				e.Message.ToolCalls = []llm.ToolCall{
					{ID: "33333333333333333333333333333333", Name: "codemode"},
				}
			case "role":
				e.Message.Role = llm.User
			case "missing":
				e.Message = &Message{
					Message: llm.Message{
						Role:       llm.Tool,
						ToolCallID: "11111111111111111111111111111111",
					},
				}
			}
			e.Seq = s.LastSeq + 1
			if err := s.Apply(e); err == nil {
				t.Fatal("accepted invalid audit marker")
			}
			if s.LastSeq != 4 || len(s.Messages) != 1 {
				t.Fatal("invalid event mutated state")
			}
		})
	}
}

func TestNestedAuditNativeCheckpointProviderSwitchAndFacts(t *testing.T) {
	events := nestedPrefix()
	result := memoryResult(
		"11111111111111111111111111111111",
		MemoryAdd,
		Fact{ID: "fact", Level: LevelSession, Scope: "s1", Text: "nested memory"},
	)
	result.Message.ParentCall = "outer"
	events = append(
		events,
		result,
		message(llm.Message{Role: llm.Tool, ToolCallID: "outer", Text: "answer"}, ""),
		nativeCompactEvent(t, nativeCheckpoint),
	)
	s := fold(t, events...)
	if got := s.ConversationFor("codex", "model"); len(got) != 1 || got[0].Replay == nil {
		t.Fatalf("checkpoint: %+v", got)
	}
	if got := s.ConversationFor(
		"claude",
		"other",
	); len(got) != 2 ||
		got[0].ToolCalls[0].ID != "outer" {
		t.Fatalf("provider switch: %+v", got)
	}
	if len(s.SessionFacts()) != 1 {
		t.Fatal("nested memory result not remembered")
	}
	if len(s.Recalled()) != 0 {
		t.Fatal("audit memory was attributed to model")
	}
}

func TestNestedAuditRecoveryAndNextTurn(t *testing.T) {
	s := fold(t, nestedPrefix()...)
	for _, call := range s.OpenCalls() {
		err := s.Apply(
			Event{
				Seq:  s.LastSeq + 1,
				Type: TypeMessage,
				Message: &Message{
					ParentCall: s.ParentCall(call.ID),
					Failed:     true,
					Message: llm.Message{
						Role:       llm.Tool,
						ToolCallID: call.ID,
						Text:       "outcome unknown",
					},
				},
			},
		)
		if err != nil {
			t.Fatal(err)
		}
	}
	if len(s.OpenCalls()) != 0 || len(s.Messages) != 2 {
		t.Fatal("recovery leaked audit message")
	}
	for _, e := range []Event{{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "turn", Status: Interrupted}}, {Type: TypeTurnStart, TurnStart: &TurnStart{ID: "next"}}} {
		e.Seq = s.LastSeq + 1
		if err := s.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if s.ParentCall("11111111111111111111111111111111") != "" || len(s.OpenCalls()) != 0 {
		t.Fatal("nested provenance crossed turns")
	}
}

func TestNestedAuditRejectsEarlyParentResult(t *testing.T) {
	s := fold(t, nestedPrefix()...)
	outer := message(llm.Message{Role: llm.Tool, ToolCallID: "outer", Text: "answer"}, "")
	outer.Seq = s.LastSeq + 1
	if err := s.Apply(outer); err == nil {
		t.Fatal("accepted parent result with unresolved child")
	}
	if s.LastSeq != 4 || len(s.Messages) != 1 || len(s.OpenCalls()) != 2 {
		t.Fatal("rejected parent result mutated state")
	}
	inner := Event{
		Seq:  s.LastSeq + 1,
		Type: TypeMessage,
		Message: &Message{
			ParentCall: "outer",
			Message:    llm.Message{Role: llm.Tool, ToolCallID: "11111111111111111111111111111111"},
		},
	}
	if err := s.Apply(inner); err != nil {
		t.Fatal(err)
	}
	outer.Seq = s.LastSeq + 1
	if err := s.Apply(outer); err != nil {
		t.Fatal(err)
	}
	if len(s.OpenCalls()) != 0 {
		t.Fatal("calls remain open")
	}
}
