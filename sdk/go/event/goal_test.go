package event

import "testing"

// TestGoalsFoldFromTheirEvents moves a goal through its statuses as the
// log records them, and keeps a log of another goal's change invalid.
func TestGoalsFoldFromTheirEvents(t *testing.T) {
	events := []Event{
		{Seq: 3, Goal: &GoalChange{ID: "g", Action: GoalSet, Objective: "Ship", Budget: 2}},
		{
			Seq: 4,
			Goal: &GoalChange{
				ID:      "g",
				Action:  GoalAudit,
				Verdict: &Verdict{Verdict: VerdictNotDone},
			},
		},
	}
	g := FoldGoal(events)
	if g.Status != GoalWorking || g.Used != 1 || g.Since != 3 {
		t.Fatalf("working: %+v", g)
	}
	events = append(
		events,
		Event{Seq: 5, Goal: &GoalChange{ID: "g", Action: GoalPause, Reason: "You paused it"}},
		Event{Seq: 6, Goal: &GoalChange{ID: "g", Action: GoalResume}},
		Event{
			Seq: 7,
			Goal: &GoalChange{
				ID:      "g",
				Action:  GoalAudit,
				Verdict: &Verdict{Verdict: VerdictNotDone, Reason: "Tests did not run"},
			},
		},
	)
	g = FoldGoal(events)
	if g.Status != GoalPaused || g.Reason != "Used its 2 turns; Jev: tests did not run" ||
		!g.Active() {
		t.Fatalf("over budget: %+v", g)
	}
	events = append(
		events,
		Event{Seq: 8, Goal: &GoalChange{ID: "g", Action: GoalEdit, Budget: 4}},
		Event{Seq: 9, Goal: &GoalChange{ID: "g", Action: GoalResume}},
		Event{
			Seq: 10,
			Goal: &GoalChange{
				ID:      "g",
				Action:  GoalAudit,
				Verdict: &Verdict{Verdict: VerdictVerified},
			},
		},
	)
	if g = FoldGoal(events); g.Status != GoalVerified || g.Active() || g.Last() == nil {
		t.Fatalf("verified: %+v", g)
	}
	var s State
	if err := s.applyGoal(Event{Goal: &GoalChange{ID: "h", Action: GoalPause}}); err == nil {
		t.Error("paused a goal that was never set")
	}
	if err := CheckGoal(GoalChange{Action: GoalSet}); err == nil {
		t.Error("a goal without an objective")
	}
	if err := CheckGoal(
		GoalChange{Action: GoalSet, Objective: "x", Budget: MaxGoalBudget + 1},
	); err == nil {
		t.Error("a budget past the bound")
	}
}
