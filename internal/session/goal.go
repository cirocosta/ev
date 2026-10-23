package session

import (
	"context"
	"errors"
	"slices"
	"unicode"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
)

// ErrNoAuditor refuses a goal on a server that cannot audit one.
var ErrNoAuditor = errors.New(
	"goals need a completion auditor; enable decisions in Settings > Defaults",
)

// GoalAuditor judges a goal's latest chunk of work: whether the events
// of the session show its objective done.
type GoalAuditor func(ctx context.Context, events []event.Event, goal event.GoalState) (*event.Verdict, error)

// Goal changes the session's goal for client: set or edit it, pause,
// resume, or clear it. Setting a goal sends its objective as input, and
// resuming an idle goal sends the next chunk's words, so that work
// starts at once.
func (s *Session) Goal(client string, change event.GoalChange) error {
	if err := s.executableWorkspace(); err != nil {
		return err
	}
	if err := event.CheckGoal(change); err != nil {
		return err
	}
	if (change.Action == event.GoalSet || change.Action == event.GoalResume) &&
		!s.deps.auditAvailable() {
		return ErrNoAuditor
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := s.actionLocked(client); err != nil {
		return err
	}
	if s.planningBlocksGoalLocked(change.Action) {
		return errors.New("leave planning mode with /plan off before starting a goal")
	}
	if err := s.goalIDLocked(&change); err != nil {
		return err
	}
	change.Verdict, change.Reason = nil, ""
	if change.Action == event.GoalPause {
		change.Reason = "You paused it"
	}
	if err := s.appendLocked(event.Event{Type: event.TypeGoal, Goal: &change}); err != nil {
		return err
	}
	return s.startGoalLocked(change)
}

// goalIDLocked names the goal a change is for: a new one, or the
// session's, which must still be there to change.
func (s *Session) goalIDLocked(change *event.GoalChange) error {
	goal := s.state.Goal
	switch {
	case change.Action == event.GoalSet:
		change.ID = event.NewID()
	case goal == nil || !goal.Active() && change.Action != event.GoalClear:
		return errors.New("the session has no goal to change; set one with /goal OBJECTIVE")
	default:
		change.ID = goal.ID
	}
	return nil
}

// startGoalLocked starts the work a change asks for: a new goal's
// objective, or a resumed goal's next chunk when no turn runs.
func (s *Session) startGoalLocked(change event.GoalChange) error {
	switch change.Action {
	case event.GoalSet:
		return s.queueLocked(change.Objective)
	case event.GoalResume:
		if s.state.Turn == "" && !s.auditing {
			return s.queueLocked(resumePrompt(s.state.Goal))
		}
	}
	return nil
}

// queueLocked sends text as queued input, starting a turn when none
// runs; the client that asked was checked already.
func (s *Session) queueLocked(text string) error {
	input := event.Input{ID: event.NewID(), Text: text, Mode: event.Queue}
	if err := s.appendLocked(event.Event{Type: event.TypeInput, Input: &input}); err != nil {
		return err
	}
	if s.state.Turn == "" {
		s.startTurnLocked()
	}
	return nil
}

// afterTurnLocked moves a working goal on once a turn ended and no input
// waits: a turn that ended done goes to the auditor, one the reader stopped or
// that failed pauses the goal.
func (s *Session) afterTurnLocked() {
	goal := s.state.Goal
	if goal == nil || goal.Status != event.GoalWorking || s.state.Turn != "" ||
		len(s.state.Queue()) > 0 || s.state.DelegationWorking() || s.closing || s.broken != nil {
		return
	}
	end := s.state.Ended
	switch {
	case end == nil:
		return
	case end.Status == event.Interrupted:
		s.pauseGoalLocked("The turn was stopped")
		return
	case end.Status == event.Failed:
		s.pauseGoalLocked("The turn failed: " + end.Error)
		return
	}
	s.startAuditLocked(goal, end.ID)
}

// pauseGoalLocked pauses a working goal for the reader.
func (s *Session) pauseGoalLocked(reason string) {
	goal := s.state.Goal
	if goal == nil || goal.Status != event.GoalWorking {
		return
	}
	_ = s.appendLocked(event.Event{Type: event.TypeGoal, Goal: &event.GoalChange{
		ID: goal.ID, Action: event.GoalPause, Reason: reason,
	}})
}

// startAuditLocked asks the auditor about the turn that just ended, off the
// session's lock; the verdict comes back through finishAudit.
func (s *Session) startAuditLocked(goal *event.GoalState, turn string) {
	ctx, cancel := context.WithCancel(context.Background())
	s.auditing, s.cancelAudit = true, cancel
	s.deps.touch()
	events := slices.Clip(s.events)
	snapshot := *goal
	s.turns.Go(func() {
		defer cancel()
		verdict, err := s.deps.AuditGoal(ctx, events, snapshot)
		s.mu.Lock()
		defer s.mu.Unlock()
		s.finishAuditLocked(snapshot.ID, turn, verdict, err)
	})
}

// finishAuditLocked records the auditor's verdict, unless the goal or the
// session moved on while the auditor judged, and queues the next chunk when the
// goal still works.
func (s *Session) finishAuditLocked(id, turn string, verdict *event.Verdict, err error) {
	s.auditing, s.cancelAudit = false, nil
	s.deps.touch()
	goal := s.state.Goal
	ended := s.state.Ended
	if goal == nil || goal.ID != id || goal.Status != event.GoalWorking ||
		s.state.Turn != "" || ended == nil || ended.ID != turn || s.closing {
		return
	}
	if err != nil || verdict == nil {
		reason := "The completion auditor could not judge the turn"
		if err != nil {
			reason += ": " + err.Error()
		}
		s.pauseGoalLocked(reason)
		return
	}
	verdict.Turn = turn
	err = s.appendLocked(event.Event{Type: event.TypeGoal, Goal: &event.GoalChange{
		ID: id, Action: event.GoalAudit, Verdict: verdict,
	}})
	if err == nil && s.state.Goal.Status == event.GoalWorking {
		_ = s.queueLocked(continuePrompt(s.state.Goal, verdict))
	}
}

// continuePrompt is the steer of a goal's next chunk: the auditor's reason and
// the objective, in the words a client shows as a continuation.
func continuePrompt(goal *event.GoalState, v *event.Verdict) string {
	reason := "it found the goal unfinished"
	if v != nil && v.Reason != "" {
		reason = lowerFirst(v.Reason)
	}
	return "An independent completion auditor reviewed your last turn: " + reason +
		". Keep working toward the goal: " + goal.Objective +
		"\n\nInspect the current state and complete the remaining work the goal asks for. " +
		"Keep its scope and permission rules. Do not repeat tool effects without checking their outcome. " +
		"If you are blocked, report the concrete blocker. Verify completion before your final response."
}

// resumePrompt is the steer that resumes a paused goal.
func resumePrompt(goal *event.GoalState) string {
	return "Resume working toward the goal: " + goal.Objective +
		"\n\nInspect the current state first; earlier turns may have done part of it. " +
		"Verify completion before your final response."
}

func lowerFirst(text string) string {
	r, size := utf8.DecodeRuneInString(text)
	return string(unicode.ToLower(r)) + text[size:]
}

// goalLocked is the goal as a listing shows it: a copy, auditing while
// the auditor judges, without its older verdicts.
func (s *Session) goalLocked() *event.GoalState {
	goal := s.state.Goal
	if goal == nil {
		return nil
	}
	out := *goal
	out.Audits = nil
	if last := goal.Last(); last != nil {
		out.Audits = []event.Verdict{*last}
	}
	if s.auditing && out.Status == event.GoalWorking {
		out.Status = GoalAuditing
	}
	return &out
}

// GoalAuditing is the status a listing gives a working goal while the auditor
// judges its last turn.
const GoalAuditing = "auditing"

func (s *Session) planningBlocksGoalLocked(action string) bool {
	return s.state.Planning != nil && s.state.Planning.Enabled &&
		(action == event.GoalSet || action == event.GoalResume)
}

func (d *Deps) auditAvailable() bool {
	return d.AuditGoal != nil && (d.AuditAvailable == nil || d.AuditAvailable())
}
