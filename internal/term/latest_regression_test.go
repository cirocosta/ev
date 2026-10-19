package term

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestToolResultStaysCollapsed(t *testing.T) {
	var s latestSink
	v := NewView(&s, ViewOptions{})
	if err := v.Apply(
		event.Event{
			Type: event.TypeMessage,
			Message: &event.Message{
				Role:      llm.Assistant,
				ToolCalls: []llm.ToolCall{{ID: "a", Name: "read"}},
			},
		},
	); err != nil {
		t.Fatal(err)
	}
	if err := v.Apply(
		event.Event{
			Type:    event.TypeMessage,
			Message: &event.Message{Role: llm.Tool, ToolCallID: "a", Text: "complete result"},
		},
	); err != nil {
		t.Fatal(err)
	}
	if s.expanded != "" {
		t.Fatal("tool result expanded automatically")
	}
}
