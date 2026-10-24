package term

import (
	"bytes"
	"encoding/json"
	"testing"

	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
)

// TestPlanPrintsAChecklistThenProgress prints the steps once, and one
// line for each later call that only moves them along.
func TestPlanPrintsAChecklistThenProgress(t *testing.T) {
	var out bytes.Buffer
	v := NewView(&out, ViewOptions{})
	planned := func(id string, statuses ...string) {
		t.Helper()
		plan := &event.Plan{Title: "Ship"}
		for i, status := range statuses {
			plan.Steps = append(
				plan.Steps,
				event.Step{Text: []string{"build", "test"}[i], Status: status},
			)
		}
		args, _ := json.Marshal(plan)
		for _, m := range []*event.Message{
			{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{
				{ID: id, Name: "plan", Arguments: args},
			}}},
			{
				Message: llm.Message{Role: llm.Tool, ToolCallID: id, Text: "ok"},
				Facts:   &event.Facts{Plan: plan},
			},
		} {
			if err := v.Apply(
				event.Event{Seq: 1, Type: event.TypeMessage, Message: m},
			); err != nil {
				t.Fatal(err)
			}
		}
	}
	planned("p1", event.StepInProgress, event.StepPending)
	planned("p2", event.StepDone, event.StepInProgress)
	planned("p3", event.StepDone, event.StepDone)
	want := "plan Ship (0/2)\n  [>] build\n  [ ] test\n" +
		"plan Ship (1/2) now: test\n" +
		"plan Ship (2/2)\n"
	if got := out.String(); got != want {
		t.Fatalf("got:\n%s\nwant:\n%s", got, want)
	}
}
