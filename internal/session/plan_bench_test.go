package session

import (
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// BenchmarkListingPlan measures projection and JSON encoding at the plan tool's
// limits, including four-byte Unicode characters rather than only ASCII.
func BenchmarkListingPlan(b *testing.B) {
	plan := &event.Plan{Title: "Ship", Steps: make([]event.Step, 30)}
	for i := range plan.Steps {
		plan.Steps[i] = event.Step{
			Text:   strings.Repeat("\U0001f680", 500),
			Status: event.StepPending,
		}
	}
	plan.Steps[0].Status = event.StepInProgress
	for _, detailed := range []bool{false, true} {
		name := "summary"
		if detailed {
			name = "steps"
		}
		b.Run(name, func(b *testing.B) {
			project := func() Info {
				var progress *PlanProgress
				if detailed {
					progress = planProgress(plan)
				} else {
					done, total, current := plan.Progress()
					progress = &PlanProgress{
						Title:   plan.Title,
						Done:    done,
						Total:   total,
						Current: current,
					}
				}
				return Info{ID: "representative", Status: StatusIdle, Plan: progress}
			}
			data, err := json.Marshal(project())
			if err != nil {
				b.Fatal(err)
			}
			b.ReportAllocs()
			b.ResetTimer()
			for b.Loop() {
				if _, err := json.Marshal(project()); err != nil {
					b.Fatal(err)
				}
			}
			b.ReportMetric(float64(len(data)), "payload-bytes")
		})
	}
}
