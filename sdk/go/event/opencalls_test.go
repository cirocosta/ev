package event

import (
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestOpenCallsSurviveInterleavedRuntimeMessages(t *testing.T) {
	s := fold(
		t,
		start(),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "turn"}},
		message(
			llm.Message{
				Role:      llm.Assistant,
				ToolCalls: []llm.ToolCall{{ID: "first", Name: "Bash"}},
			},
			"",
		),
		message(
			llm.Message{
				Role:      llm.Assistant,
				Text:      "working",
				ToolCalls: []llm.ToolCall{{ID: "second", Name: "Read"}},
			},
			"",
		),
		message(llm.Message{Role: llm.Tool, ToolCallID: "second", Text: "read"}, ""),
		message(llm.Message{Role: llm.User, Text: "steering"}, ""),
	)
	calls := s.OpenCalls()
	if len(calls) != 1 || calls[0].ID != "first" {
		t.Fatalf("open calls = %+v", calls)
	}
}

func TestOpenCallsDoNotCrossTurns(t *testing.T) {
	s := fold(
		t,
		start(),
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "old"}},
		message(
			llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "old", Name: "Bash"}}},
			"",
		),
		Event{Type: TypeTurnEnd, TurnEnd: &TurnEnd{ID: "old", Status: Interrupted}},
		Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "new"}},
		message(
			llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "new", Name: "Read"}}},
			"",
		),
	)
	calls := s.OpenCalls()
	if len(calls) != 1 || calls[0].ID != "new" {
		t.Fatalf("open calls = %+v", calls)
	}
}
