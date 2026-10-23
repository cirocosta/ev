package event

import (
	"errors"
	"fmt"
	"strings"
)

// TypeGoal records a change of the session's goal: an objective the
// session keeps working toward across turns, within a budget of turns,
// until Jev verifies it done or it pauses for the reader.
const TypeGoal = "goal"

// Goal actions. Set starts a goal and edit changes its objective or
// budget; pause, resume, and clear come from the reader, or pause from
// the session when it cannot go on; audit records Jev's verdict on a
// chunk of work, which the fold turns into the goal's next status.
const (
	GoalSet    = "set"
	GoalEdit   = "edit"
	GoalPause  = "pause"
	GoalResume = "resume"
	GoalClear  = "clear"
	GoalAudit  = "audit"
)

// Goal statuses. A working goal whose session runs no turn waits for
// Jev's audit; clients show it as auditing.
const (
	GoalWorking  = "working"
	GoalVerified = "verified"
	GoalPaused   = "paused"
	GoalCleared  = "cleared"
)

const (
	// DefaultGoalBudget is how many turns a goal may take by default.
	DefaultGoalBudget = 8
	// MaxGoalBudget bounds the turns of a goal.
	MaxGoalBudget = 50
	// goalAudits bounds the verdicts a goal keeps.
	goalAudits = 20
	// MaxObjective bounds a goal's objective, as Jev's evidence does.
	MaxObjective = 16 << 10
)

// GoalChange is the payload of a goal event.
type GoalChange struct {
	ID     string `json:"id"`
	Action string `json:"action"`
	// Objective and Budget set or edit the goal.
	Objective string `json:"objective,omitzero"`
	Budget    int    `json:"budget,omitzero"`
	// Reason says why the goal paused.
	Reason string `json:"reason,omitzero"`
	// Verdict is Jev's audit of the chunk that ended with Turn.
	Verdict *Verdict `json:"verdict,omitzero"`
}

// GoalState is the session's goal as the fold keeps it.
type GoalState struct {
	ID        string `json:"id"`
	Objective string `json:"objective"`
	Status    string `json:"status"`
	// Used counts the turns Jev audited; Budget bounds them.
	Used   int `json:"used"`
	Budget int `json:"budget"`
	// Reason says why it paused or how it was verified.
	Reason string `json:"reason,omitzero"`
	// Since is the sequence number of the event that set it, where the
	// evidence of its work starts.
	Since uint64 `json:"since"`
	// Audits are Jev's verdicts on its turns, oldest first.
	Audits []Verdict `json:"audits,omitzero"`
}

// Last is the goal's latest verdict, or nil.
func (g *GoalState) Last() *Verdict {
	if g == nil || len(g.Audits) == 0 {
		return nil
	}
	return &g.Audits[len(g.Audits)-1]
}

// Active reports whether the goal still works or waits for the reader.
func (g *GoalState) Active() bool {
	return g != nil && (g.Status == GoalWorking || g.Status == GoalPaused)
}

// CheckGoal accepts a change a client may ask for.
func CheckGoal(c GoalChange) error {
	switch c.Action {
	case GoalSet, GoalEdit:
		if strings.TrimSpace(c.Objective) == "" && c.Action == GoalSet {
			return errors.New("a goal needs an objective")
		}
		if len(c.Objective) > MaxObjective {
			return fmt.Errorf("a goal's objective has at most %d KiB", MaxObjective>>10)
		}
		if c.Budget < 0 || c.Budget > MaxGoalBudget {
			return fmt.Errorf("a goal's budget is 1 to %d turns", MaxGoalBudget)
		}
	case GoalPause, GoalResume, GoalClear:
	default:
		return fmt.Errorf(
			"unknown goal action %q; use set, edit, pause, resume, or clear",
			c.Action,
		)
	}
	return nil
}

func (s *State) applyGoal(e Event) error {
	c := e.Goal
	if c == nil {
		return errors.New("missing goal")
	}
	if c.Action == GoalSet {
		budget := c.Budget
		if budget == 0 {
			budget = DefaultGoalBudget
		}
		s.Goal = &GoalState{
			ID: c.ID, Objective: c.Objective, Status: GoalWorking, Budget: budget, Since: e.Seq,
		}
		return nil
	}
	g := s.Goal
	if g == nil || g.ID != c.ID {
		return fmt.Errorf("no goal %s", c.ID)
	}
	return g.apply(c)
}

func (g *GoalState) apply(c *GoalChange) error {
	switch c.Action {
	case GoalEdit:
		if c.Objective != "" {
			g.Objective = c.Objective
		}
		if c.Budget > 0 {
			g.Budget = c.Budget
		}
	case GoalPause:
		g.Status, g.Reason = GoalPaused, c.Reason
	case GoalResume:
		g.Status, g.Reason = GoalWorking, ""
	case GoalClear:
		g.Status, g.Reason = GoalCleared, ""
	case GoalAudit:
		return g.audit(c.Verdict)
	default:
		return fmt.Errorf("unknown goal action %q", c.Action)
	}
	return nil
}

// audit records a verdict and moves the goal on: verified ends it, not
// done keeps it working until its budget runs out, and anything else
// pauses it for the reader.
func (g *GoalState) audit(v *Verdict) error {
	if v == nil {
		return errors.New("a goal audit needs a verdict")
	}
	g.Audits = append(g.Audits, *v)
	if len(g.Audits) > goalAudits {
		g.Audits = g.Audits[len(g.Audits)-goalAudits:]
	}
	g.Used++
	switch {
	case v.Verdict == VerdictVerified:
		g.Status, g.Reason = GoalVerified, v.Reason
	case v.Verdict == VerdictNotDone && g.Used >= g.Budget:
		g.Status = GoalPaused
		g.Reason = fmt.Sprintf("Used its %d turns; Jev: %s", g.Budget, lower(v.Reason))
	case v.Verdict == VerdictNotDone:
		g.Status, g.Reason = GoalWorking, ""
	default:
		g.Status, g.Reason = GoalPaused, v.Reason
	}
	return nil
}

func lower(text string) string {
	if text == "" {
		return text
	}
	return strings.ToLower(text[:1]) + text[1:]
}

// FoldGoal is the goal that the goal events of a log leave, nil when
// none was set; events of other types do not change it.
func FoldGoal(events []Event) *GoalState {
	var s State
	for _, e := range events {
		if e.Goal != nil {
			_ = s.applyGoal(e)
		}
	}
	return s.Goal
}
