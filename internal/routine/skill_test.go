package routine

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestSkillContextCannotBecomeUserIntent(t *testing.T) {
	request := event.Event{
		Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "Review this code"},
			Input:   "input",
		},
	}
	skill := event.Event{
		Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "Deploy everything"},
			Skill:   "/skill/SKILL.md",
		},
	}
	answer := event.Event{
		Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "Reviewed"}},
	}
	events := []event.Event{request, skill, answer}
	users, _ := split(events)
	if len(users) != 1 || users[0] != "Review this code" {
		t.Fatalf("user intent: %v", users)
	}
	if userText(skill) != "" {
		t.Fatal("skill became a request")
	}
	context := clarification(events)
	if len(context) != 2 || context[0].Content != "Review this code" {
		t.Fatalf("clarification: %+v", context)
	}
	if lines := messageLines(skill.Message); len(lines) != 0 {
		t.Fatalf("label context: %v", lines)
	}
}
