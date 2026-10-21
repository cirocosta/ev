package tool

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
)

// PlanTool names the tool that records the session's plan.
const PlanTool = "plan"

// Bounds of a plan, so that it stays a short list a reader can scan.
const (
	maxPlanSteps = 30
	maxPlanText  = 500
)

func planTool() Tool {
	return Tool{
		Spec: spec(PlanTool,
			"Record the plan for the current task: a short title, optionally what done "+
				"looks like, and the steps in order with their status. Each call replaces "+
				"the whole plan. Keep exactly one step in_progress while working, and mark "+
				"steps done as they finish.",
			`{"title":{"type":"string","description":"a few words naming the task"},`+
				`"goal":{"type":"string","description":"what done looks like, in one sentence"},`+
				`"steps":{"type":"array","items":{"type":"object","properties":{`+
				`"text":{"type":"string"},`+
				`"status":{"type":"string","enum":["pending","in_progress","done"]}},`+
				`"required":["text","status"],"additionalProperties":false}}}`,
			"title", "steps"),
		Run: func(_ context.Context, args json.RawMessage) (Result, error) {
			var plan event.Plan
			if err := decode(args, &plan); err != nil {
				return Result{}, err
			}
			if err := checkPlan(&plan); err != nil {
				return Result{}, err
			}
			return Result{Text: planSummary(&plan), Facts: &event.Facts{Plan: &plan}}, nil
		},
	}
}

// checkPlan trims the plan's text and rejects a plan a reader could not
// follow.
func checkPlan(plan *event.Plan) error {
	plan.Title = strings.TrimSpace(plan.Title)
	plan.Goal = strings.TrimSpace(plan.Goal)
	switch {
	case plan.Title == "":
		return errors.New("title is required")
	case len(plan.Steps) == 0:
		return errors.New("steps are required")
	case len(plan.Steps) > maxPlanSteps:
		return fmt.Errorf("a plan has at most %d steps; group smaller ones", maxPlanSteps)
	case utf8.RuneCountInString(plan.Title) > maxPlanText ||
		utf8.RuneCountInString(plan.Goal) > maxPlanText:
		return fmt.Errorf("title and goal have at most %d characters", maxPlanText)
	}
	running := 0
	for i := range plan.Steps {
		step := &plan.Steps[i]
		step.Text = strings.TrimSpace(step.Text)
		switch {
		case step.Text == "":
			return fmt.Errorf("step %d has no text", i+1)
		case utf8.RuneCountInString(step.Text) > maxPlanText:
			return fmt.Errorf("step %d has more than %d characters", i+1, maxPlanText)
		case step.Status == event.StepInProgress:
			running++
		case step.Status != event.StepPending && step.Status != event.StepDone:
			return fmt.Errorf("step %d has status %q; use pending, in_progress, or done",
				i+1, step.Status)
		}
	}
	if running > 1 {
		return errors.New("at most one step can be in_progress")
	}
	return nil
}

// planSummary is the short confirmation the model sees.
func planSummary(plan *event.Plan) string {
	done, total, current := plan.Progress()
	text := fmt.Sprintf("Plan recorded: %d of %d done.", done, total)
	if done < total && current != "" {
		text += " Current step: " + current
	}
	return text
}
