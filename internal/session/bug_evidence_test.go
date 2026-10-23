package session

import (
	"encoding/json"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestBugEvidenceNamesAcrossTurns(t *testing.T) {
	const source = `[
 {"seq":1,"type":"session","session":{"id":"11111111111111111111111111111111"}},
 {"seq":2,"type":"turn.start","turn_start":{"id":"first"}},
 {"seq":3,"type":"message","message":{"role":"assistant","tool_calls":[{"id":"call_1","name":"shell","arguments":"{}"}]}},
 {"seq":4,"type":"message","message":{"role":"tool","tool_call_id":"call_1","text":"first result"}},
 {"seq":5,"type":"turn.end","turn_end":{"id":"first","status":"done"}},
 {"seq":6,"type":"turn.start","turn_start":{"id":"second"}},
 {"seq":7,"type":"message","message":{"role":"assistant","tool_calls":[{"id":"call_1","name":"read","arguments":"{}"}]}},
 {"seq":8,"type":"message","message":{"role":"tool","tool_call_id":"call_1","text":"second result"}}
 ]`
	var events []event.Event
	if err := json.Unmarshal([]byte(source), &events); err != nil {
		t.Fatal(err)
	}
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			t.Fatalf("invalid fixture event %d: %v", e.Seq, err)
		}
	}
	_, records := bugInput(event.BugReport{Through: 8}, events, nil)
	if len(records) != 2 {
		t.Fatalf("records=%+v", records)
	}
	if records[0].Tool != "shell" || records[1].Tool != "read" {
		t.Fatalf("misattributed tool results: %+v", records)
	}
}

func TestBugEvidenceFindsCallsBeforeSelectedWindow(t *testing.T) {
	events := []event.Event{
		{
			Seq:     1,
			Type:    event.TypeSession,
			Session: &event.Session{ID: "11111111111111111111111111111111"},
		},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq: 3, Type: event.TypeMessage,
			Message: &event.Message{Message: llm.Message{
				Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "call", Name: "shell"}},
			}},
		},
	}
	for range 30 {
		events = append(events, event.Event{
			Seq: uint64(len(events) + 1), Type: event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "progress"}},
		})
	}
	events = append(events, event.Event{
		Seq: uint64(len(events) + 1), Type: event.TypeMessage,
		Message: &event.Message{Message: llm.Message{
			Role: llm.Tool, ToolCallID: "call", Text: "result",
		}},
	})
	_, records := bugInput(event.BugReport{Through: uint64(len(events))}, events, nil)
	if len(records) != 24 || records[23].Tool != "shell" || records[23].Text != "result" {
		t.Fatalf("lost tool identity outside evidence window: %+v", records)
	}
}
