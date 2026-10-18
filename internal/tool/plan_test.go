package tool

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestPlanRecordsTheTrimmedPlanInFacts(t *testing.T) {
	s, _ := newSet(t)
	r := result(t, s, PlanTool, `{"title":" Fix parser ","goal":"tests pass","steps":[`+
		`{"text":"read","status":"done"},{"text":" fix ","status":"in_progress"},`+
		`{"text":"test","status":"pending"}]}`)
	if r.Failed || r.Facts == nil || r.Facts.Plan == nil {
		t.Fatalf("result = %+v", r)
	}
	plan := r.Facts.Plan
	if plan.Title != "Fix parser" || plan.Goal != "tests pass" || plan.Steps[1].Text != "fix" {
		t.Fatalf("plan = %+v", plan)
	}
	if r.Text != "Plan recorded: 1 of 3 done. Current step: fix" {
		t.Fatalf("text = %q", r.Text)
	}
}

func TestPlanRejectsPlansNobodyCouldFollow(t *testing.T) {
	s, _ := newSet(t)
	for args, want := range map[string]string{
		`{"title":"","steps":[{"text":"a","status":"done"}]}`:     "title is required",
		`{"title":"t","steps":[]}`:                                "steps are required",
		`{"title":"t","steps":[{"text":" ","status":"done"}]}`:    "step 1 has no text",
		`{"title":"t","steps":[{"text":"a","status":"started"}]}`: "use pending",
		`{"title":"t","steps":[{"text":"a","status":"in_progress"},` +
			`{"text":"b","status":"in_progress"}]}`: "at most one step",
		`{"title":"t","steps":[{"text":"a","status":"done","x":1}]}`: "invalid arguments",
	} {
		r := result(t, s, PlanTool, args)
		if !r.Failed || r.Facts != nil || !strings.Contains(r.Text, want) {
			t.Errorf("%s: %+v, want %q", args, r, want)
		}
	}
}

func TestPlanProgressNamesTheStepInProgress(t *testing.T) {
	plan := event.Plan{Steps: []event.Step{
		{Text: "a", Status: event.StepDone},
		{Text: "b", Status: event.StepPending},
		{Text: "c", Status: event.StepInProgress},
	}}
	if done, total, current := plan.Progress(); done != 1 || total != 3 || current != "c" {
		t.Fatalf("progress = %d %d %q", done, total, current)
	}
	plan.Steps[2].Status = event.StepPending
	if _, _, current := plan.Progress(); current != "b" {
		t.Fatalf("current = %q", current)
	}
}
