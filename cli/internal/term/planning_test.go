package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestPlanningContextIsNotRenderedAsHumanInput(t *testing.T) {
	var out bytes.Buffer
	view := NewView(&out, ViewOptions{})
	for _, e := range []event.Event{
		{Type: event.TypePlanning, Planning: &event.PlanningChange{Enabled: true}},
		{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "internal planning instructions"}, Planning: true,
		}},
		{Type: event.TypeMessage, Message: &event.Message{
			Message: llm.Message{Role: llm.User, Text: "I edited the draft"},
		}},
		{Type: event.TypePlanning, Planning: &event.PlanningChange{Enabled: false}},
	} {
		if err := view.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	got := out.String()
	for _, want := range []string{"Plan mode on", "Plan mode off", "planning guidance updated", "> I edited the draft"} {
		if !strings.Contains(got, want) {
			t.Errorf("missing %q in %q", want, got)
		}
	}
	if strings.Contains(got, "internal planning instructions") {
		t.Fatalf("model-only guidance appeared as human input: %q", got)
	}
}
