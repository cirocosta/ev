// Package notify brings what needs the user to their attention: an
// approval or a question that waits, a turn that failed or finished
// while nobody watched, subagents that finished, a machine that went
// offline, and Jev's verdicts on finished work. Each notification is a
// view of the state behind it, kept in one slot per session or machine
// and updated in place as that state moves, and most carry the actions
// that answer it.
package notify

import (
	"cmp"
	"fmt"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

// Kinds of notifications.
const (
	KindApproval  = "approval"
	KindQuestion  = "question"
	KindFailed    = "failed"
	KindFinished  = "finished"
	KindSubagents = "subagents"
	KindJev       = "jev"
	KindMachine   = "machine"
	// KindMemory says that memory's consolidation proposes changes for
	// the user to decide.
	KindMemory = "memory"
	// KindRoutine is a run of a routine of the user that finished.
	KindRoutine = "routine"
	// KindGoal is a goal that Jev verified, or that paused for the user.
	KindGoal = "goal"
)

// Levels say how loudly a client may show a notification: an important
// one stays until it is answered and may reach the system's notification
// center; a normal one shows briefly; a quiet one only lists.
const (
	LevelImportant = "important"
	LevelNormal    = "normal"
	LevelQuiet     = "quiet"
)

// Effects of actions. Open is the client's own: it shows the target.
const (
	EffectOpen    = "open"
	EffectApprove = "approve"
	EffectDeny    = "deny"
	EffectAnswer  = "answer"
	EffectSteer   = "steer"
	EffectRetry   = "retry"
	EffectDismiss = "dismiss"
	// EffectResumeGoal and EffectClearGoal act on the session's goal.
	EffectResumeGoal = "resume_goal"
	EffectClearGoal  = "clear_goal"
)

// Notification is one thing that asks for the user's attention.
type Notification struct {
	// ID names the slot: session/ID, subagents/PARENT, or machine/NAME.
	ID    string `json:"id"`
	Kind  string `json:"kind"`
	Level string `json:"level"`
	// Title says what happened in a few words; Detail names the session
	// and the specifics.
	Title  string `json:"title"`
	Detail string `json:"detail,omitzero"`
	Target Target `json:"target"`
	// Actions answer the notification. For questions, Primary marks an
	// explicit recommendation.
	Actions []Action `json:"actions,omitzero"`
	// State names the state the notification shows, such as the waiting
	// approval's id or the ended turn's; a change of state raises it
	// again, and a dismissed state stays dismissed.
	State   string    `json:"state"`
	Created time.Time `json:"created"`
	Updated time.Time `json:"updated"`
	Read    bool      `json:"read,omitzero"`
	// Done says how it was answered, such as "Approved", once an action
	// ran.
	Done string `json:"done,omitzero"`
	// Jev is the verdict a Jev or finished notification shows.
	Jev *event.Verdict `json:"jev,omitzero"`
	// Question carries the complete pending question as a derived view.
	Question *event.Question `json:"question,omitzero"`
	// Members are the subagent sessions a subagents notification counts.
	Members []string `json:"members,omitzero"`
	// Version orders the changes of all notifications of a server.
	Version uint64 `json:"version"`
}

// Target is what a notification is about.
type Target struct {
	Session string `json:"session,omitzero"`
	Machine string `json:"machine,omitzero"`
	// Cwd and Repo place the session's project.
	Cwd  string `json:"cwd,omitzero"`
	Repo string `json:"repo,omitzero"`
}

// Action is one way to answer a notification, with its typed effect.
type Action struct {
	// ID names the action within its notification.
	ID      string `json:"id"`
	Label   string `json:"label"`
	Effect  string `json:"effect"`
	Primary bool   `json:"primary,omitzero"`
	// Approval is the approval that approve and deny decide.
	Approval string `json:"approval,omitzero"`
	// Question and Option answer a question with one option.
	Question string `json:"question,omitzero"`
	Option   int    `json:"option,omitzero"`
	// Text is what steer and retry send to the session.
	Text string `json:"text,omitzero"`
}

// Done names what running a successful action did, for history.
func (a Action) Done() string {
	switch a.Effect {
	case EffectApprove:
		return "Approved"
	case EffectDeny:
		return "Denied"
	case EffectAnswer:
		return "Answered " + a.Label
	case EffectSteer:
		return "Continued"
	case EffectRetry:
		return "Retried"
	case EffectResumeGoal:
		return "Resumed"
	case EffectClearGoal:
		return "Cleared"
	}
	return ""
}

// SessionSlot names the notification slot of a session.
func SessionSlot(id string) string { return "session/" + id }

// SubagentSlot names the slot that counts a parent's finished subagents.
func SubagentSlot(parent string) string { return "subagents/" + parent }

// MemorySlot names the slot of memory's open proposals.
const MemorySlot = "memory/proposals"

// MachineSlot names the slot of a machine.
func MachineSlot(name string) string { return "machine/" + name }

// FromSession is the notification a session calls for now, given the
// one its slot holds, which it may update in place, and the session's
// last verdict; nil means the slot should be empty. A subagent session
// calls for none of its own.
func FromSession(s session.Info, verdict *event.Verdict, prev *Notification) *Notification {
	switch {
	case s.Status == session.StatusClosed:
		return nil
	case s.Approval != nil:
		return approval(s)
	case goalSpeaks(s):
		return goal(s, prev)
	case s.Question != nil:
		return question(s)
	case s.Status == session.StatusRunning || s.Ended == nil:
		return settled(prev)
	case s.Parent != nil:
		return settled(prev)
	}
	end := s.Ended
	if prev != nil && prev.State == endState(end) && !newVerdict(prev, verdict, end) {
		return prev
	}
	switch end.Status {
	case event.Failed:
		return failed(s)
	case event.Done:
		return finished(s, verdictOf(verdict, end), prev)
	}
	// an interrupt is the user's own doing.
	return settled(prev)
}

// settled keeps what a slot showed of an earlier state, now that its
// session moved on: what waited is answered, and actions on a finished
// turn no longer apply.
func settled(prev *Notification) *Notification {
	if prev == nil || prev.Kind == KindApproval || prev.Kind == KindQuestion {
		return nil
	}
	if len(prev.Actions) == 0 {
		return prev
	}
	next := *prev
	next.Actions = nil
	return &next
}

func endState(end *session.Ended) string {
	return "ended:" + cmp.Or(end.Turn, end.Time.UTC().Format(time.RFC3339Nano))
}

// verdictOf is v when it judges the turn that ended, or nil.
func verdictOf(v *event.Verdict, end *session.Ended) *event.Verdict {
	if v == nil || v.Turn == "" || v.Turn != end.Turn {
		return nil
	}
	return v
}

// newVerdict reports whether a verdict on the turn arrived since prev.
func newVerdict(prev *Notification, v *event.Verdict, end *session.Ended) bool {
	v = verdictOf(v, end)
	return v != nil && (prev.Jev == nil || !prev.Jev.Time.Equal(v.Time))
}

func approval(s session.Info) *Notification {
	a := s.Approval
	what := cmp.Or(a.Hint, a.Effect)
	return &Notification{
		Kind:   KindApproval,
		Level:  LevelImportant,
		Title:  "Approval needed",
		Detail: join(Title(s), oneLine(a.Tool+" "+what, 160)),
		State:  "approval:" + a.ID,
		Actions: []Action{
			{ID: "approve", Label: "Approve", Effect: EffectApprove, Approval: a.ID, Primary: true},
			{ID: "deny", Label: "Deny", Effect: EffectDeny, Approval: a.ID},
		},
	}
}

func question(s session.Info) *Notification {
	q := s.Question
	n := &Notification{
		Kind:     KindQuestion,
		Level:    LevelImportant,
		Title:    "Question",
		State:    "question:" + q.ID,
		Question: cloneQuestion(q),
	}
	if len(q.Questions) == 0 {
		n.Detail = Title(s)
		return n
	}
	first := q.Questions[0]
	n.Detail = join(Title(s), oneLine(first.Question, 200))
	// one simple question answers from the notification; more open the
	// session.
	if len(q.Questions) == 1 && !first.Multiple {
		for i, option := range first.Options {
			n.Actions = append(n.Actions, Action{
				ID: fmt.Sprintf("answer-%d", i), Label: option.Title, Effect: EffectAnswer,
				Question: q.ID, Option: i, Primary: option.Recommended,
			})
		}
	}
	return n
}

func failed(s session.Info) *Notification {
	why := oneLine(s.Ended.Error, 200)
	return &Notification{
		Kind:   KindFailed,
		Level:  LevelImportant,
		Title:  failedTitle(s),
		Detail: join(Title(s), why),
		State:  endState(s.Ended),
		Actions: []Action{{
			ID: "retry", Label: "Retry", Effect: EffectRetry, Primary: true,
			Text: "The last turn failed: " + cmp.Or(why, "no error was recorded") +
				". Check what it left done, then try again.",
		}},
	}
}

// finished is the notification of a turn that ended done: Jev's verdict
// when it found the work unfinished or could not tell, or else a quiet
// note for a turn that nobody watched end.
func finished(s session.Info, v *event.Verdict, prev *Notification) *Notification {
	state := endState(s.Ended)
	if v != nil && v.Verdict != event.VerdictVerified {
		title := "Jev: not done"
		if v.Verdict == event.VerdictUncertain {
			title = "Jev: uncertain"
		}
		return &Notification{
			Kind:   KindJev,
			Level:  LevelImportant,
			Title:  title,
			Detail: join(Title(s), v.Reason),
			State:  "jev:" + v.Turn,
			Jev:    v,
			Actions: []Action{
				{
					ID: "continue", Label: "Continue", Effect: EffectSteer, Primary: true,
					Text: routine.ContinuePrompt(v),
				},
				{ID: "dismiss", Label: "Dismiss", Effect: EffectDismiss},
			},
		}
	}
	shown := prev != nil && prev.State == state
	if s.Routine != nil {
		return ran(s, v, state)
	}
	if !shown && s.Watchers > 0 {
		// whoever watched saw it end; a verdict that agrees adds nothing.
		return settled(prev)
	}
	detail := Title(s)
	if v != nil {
		detail = join(detail, "Jev verified the work")
	}
	return &Notification{
		Kind:   KindFinished,
		Level:  LevelNormal,
		Title:  "Finished",
		Detail: detail,
		State:  state,
		Jev:    v,
	}
}

// ran is the notification of a routine's run that finished: whoever
// watches, it ran on its own, so it always says so.
func ran(s session.Info, v *event.Verdict, state string) *Notification {
	detail := Title(s)
	if s.Label != nil && s.Label.Title != "" {
		detail = join(detail, s.Label.Title)
	}
	if v != nil {
		detail = join(detail, "Jev verified the work")
	}
	return &Notification{
		Kind:   KindRoutine,
		Level:  LevelNormal,
		Title:  "Routine finished",
		Detail: detail,
		State:  state,
		Jev:    v,
	}
}

func failedTitle(s session.Info) string {
	if s.Routine != nil {
		return "Routine failed"
	}
	return "Turn failed"
}

// goalSpeaks reports whether a session's goal, rather than its turns,
// says what the session needs: while it works or once it ended its work.
func goalSpeaks(s session.Info) bool {
	return s.Goal != nil && s.Goal.Status != event.GoalCleared &&
		s.Status != session.StatusRunning && s.Question == nil
}

// goal is the notification of a goal that ended its work: verified, or
// paused for the user with Resume and Clear. A goal at work speaks when
// it ends, not after each turn.
func goal(s session.Info, prev *Notification) *Notification {
	g := s.Goal
	state := "goal:" + g.ID + ":" + g.Status + ":" + fmt.Sprint(g.Used)
	switch g.Status {
	case event.GoalVerified:
		return &Notification{
			Kind:  KindGoal,
			Level: LevelNormal,
			Title: "Goal verified",
			Detail: join(
				oneLine(g.Objective, 120),
				fmt.Sprintf("Jev verified it after %d turns", g.Used),
			),
			State: state,
			Jev:   g.Last(),
		}
	case event.GoalPaused:
		return &Notification{
			Kind:   KindGoal,
			Level:  LevelImportant,
			Title:  "Goal paused",
			Detail: join(oneLine(g.Objective, 120), g.Reason),
			State:  state,
			Jev:    g.Last(),
			Actions: []Action{
				{ID: "resume", Label: "Resume", Effect: EffectResumeGoal, Primary: true},
				{ID: "clear", Label: "Clear", Effect: EffectClearGoal},
			},
		}
	}
	return settled(prev)
}

// Title names a session as lists do: the routine that started it, its
// label, its first line, or its id.
func Title(s session.Info) string {
	if s.Routine != nil && s.Routine.Name != "" {
		return s.Routine.Name
	}
	if s.Label != nil && s.Label.Title != "" {
		return s.Label.Title
	}
	if line := oneLine(s.Title, 80); line != "" {
		return words(line, 60)
	}
	return s.ID[:min(len(s.ID), 12)]
}

// words cuts a line longer than n bytes at its last space, with an
// ellipsis, so that a title never ends mid-word.
func words(line string, n int) string {
	if len(line) <= n {
		return line
	}
	cut := strings.LastIndexByte(line[:n], ' ')
	if cut <= 0 {
		return oneLine(line, n)
	}
	return strings.TrimRight(line[:cut], ",.;:") + "..."
}

func join(parts ...string) string {
	var kept []string
	for i, p := range parts {
		p = strings.TrimSpace(p)
		if i < len(parts)-1 && !strings.HasSuffix(p, "...") {
			// a title that ends a sentence still joins with a colon.
			p = strings.TrimSuffix(p, ".")
		}
		if p != "" {
			kept = append(kept, p)
		}
	}
	return strings.Join(kept, ": ")
}

// oneLine is the first line of text, cut to about n bytes.
func oneLine(text string, n int) string {
	line, _, _ := strings.Cut(strings.TrimSpace(text), "\n")
	line = strings.Join(strings.Fields(line), " ")
	if len(line) <= n {
		return line
	}
	for n > 0 && !utf8.RuneStart(line[n]) {
		n--
	}
	return strings.TrimSpace(line[:n]) + "..."
}

func cloneQuestion(q *event.Question) *event.Question {
	if q == nil {
		return nil
	}
	c := *q
	c.Questions = slices.Clone(q.Questions)
	for i := range c.Questions {
		c.Questions[i].Options = slices.Clone(q.Questions[i].Options)
	}
	return &c
}
