package notify

import (
	"context"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

var (
	parentID = strings.Repeat("p", 32)
	childID  = strings.Repeat("c", 32)
	sessID   = strings.Repeat("a", 32)
)

// sessions is a fake of the manager: what each session looks like now.
type sessions struct {
	mu    sync.Mutex
	infos map[string]session.Info
}

func (s *sessions) Describe(id string) (session.Info, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	info, ok := s.infos[id]
	if !ok {
		return session.Info{}, session.ErrNotFound
	}
	return info, nil
}

func (s *sessions) set(info session.Info) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.infos[info.ID] = info
}

type clock struct{ t time.Time }

func (c *clock) now() time.Time { return c.t }

func (c *clock) tick() { c.t = c.t.Add(time.Second) }

func newCenter(t *testing.T) (*Center, *sessions, *clock) {
	t.Helper()
	c, err := New(filepath.Join(t.TempDir(), "notifications.json"))
	if err != nil {
		t.Fatal(err)
	}
	fake := &sessions{infos: make(map[string]session.Info)}
	at := &clock{t: time.Date(2026, 10, 19, 9, 0, 0, 0, time.UTC)}
	c.Sessions, c.Now = fake, at.now
	return c, fake, at
}

func idle(id, title string) session.Info {
	return session.Info{ID: id, Title: title, Status: session.StatusIdle, Cwd: "/w"}
}

func endedAs(info session.Info, turn, status, err string) session.Info {
	info.Status = session.StatusIdle
	info.Ended = &session.Ended{Turn: turn, Time: time.Now(), Status: status, Error: err}
	return info
}

func waiting(info session.Info, id string) session.Info {
	info.Status = session.StatusApproval
	info.Approval = &session.PendingApproval{
		Approval: event.Approval{ID: id, Tool: "shell", Effect: "rm -rf build"},
		Hint:     "rm -rf build",
	}
	return info
}

func (c *Center) look(fake *sessions, info session.Info) *Notification {
	fake.set(info)
	c.Changed(info.ID)
	c.Refresh()
	n, ok := c.Get(SessionSlot(info.ID))
	if !ok {
		return nil
	}
	return &n
}

// TestASessionHasOneSlotUpdatedInPlace follows one session from an
// approval to a failure to a finished turn: one notification moves
// through each state, raised again unread on each new one, and a
// state seen again changes nothing.
func TestASessionHasOneSlotUpdatedInPlace(t *testing.T) {
	c, fake, at := newCenter(t)
	base := idle(sessID, "Fix the flaky test")

	n := c.look(fake, waiting(base, "ap1"))
	if n == nil || n.Kind != KindApproval || n.Level != LevelImportant {
		t.Fatalf("approval: %+v", n)
	}
	if n.Detail != "Fix the flaky test: shell rm -rf build" || len(n.Actions) != 2 ||
		n.Actions[0].Effect != EffectApprove || !n.Actions[0].Primary {
		t.Errorf("approval says %q with %+v", n.Detail, n.Actions)
	}
	version := n.Version
	if again := c.look(fake, waiting(base, "ap1")); again.Version != version {
		t.Errorf("the same approval raised it again: %d then %d", version, again.Version)
	}
	c.Read([]string{n.ID}, false)

	at.tick()
	running := base
	running.Status = session.StatusRunning
	if n := c.look(fake, running); n != nil {
		t.Errorf("an answered approval stays: %+v", n)
	}

	at.tick()
	n = c.look(fake, endedAs(base, "t1", event.Failed, "context deadline exceeded\nmore"))
	if n == nil || n.Kind != KindFailed || n.Read {
		t.Fatalf("failed: %+v", n)
	}
	if n.Detail != "Fix the flaky test: context deadline exceeded" ||
		n.Actions[0].Effect != EffectRetry || !strings.Contains(n.Actions[0].Text, "deadline") {
		t.Errorf("failed says %q with %+v", n.Detail, n.Actions)
	}

	at.tick()
	n = c.look(fake, endedAs(base, "t2", event.Done, ""))
	if n == nil || n.Kind != KindFinished || n.Level != LevelNormal || n.Read {
		t.Fatalf("finished: %+v", n)
	}
	if !n.Created.Before(n.Updated) {
		t.Errorf("the slot kept no creation time: %v, %v", n.Created, n.Updated)
	}
}

// TestAWatchedTurnEndsQuietly leaves out a turn that a client watched
// end, and an interrupt, which is the user's own doing.
func TestAWatchedTurnEndsQuietly(t *testing.T) {
	c, fake, _ := newCenter(t)
	watched := endedAs(idle(sessID, "x"), "t1", event.Done, "")
	watched.Watchers = 1
	if n := c.look(fake, watched); n != nil {
		t.Errorf("watched: %+v", n)
	}
	if n := c.look(fake, endedAs(idle(sessID, "x"), "t2", event.Interrupted, "")); n != nil {
		t.Errorf("interrupted: %+v", n)
	}
	if n := c.look(fake, endedAs(idle(sessID, "x"), "t3", event.Done, "")); n == nil {
		t.Error("an unwatched turn ended without a notification")
	}
}

// TestJevVerdictsAnswerFinishedTurns turns a finished turn into Jev's
// verdict when it finds the work unfinished, with a Continue that steers
// with its reason; a verified turn only says so.
func TestJevVerdictsAnswerFinishedTurns(t *testing.T) {
	c, fake, at := newCenter(t)
	var verdict *event.Verdict
	c.Verdict = func(string) *event.Verdict { return verdict }
	done := endedAs(idle(sessID, "Add the parser"), "t1", event.Done, "")
	if n := c.look(fake, done); n.Kind != KindFinished || n.Jev != nil {
		t.Fatalf("before the verdict: %+v", n)
	}
	at.tick()
	verdict = &event.Verdict{
		Turn: "t1", Verdict: event.VerdictNotDone, Time: at.now(),
		Reason: "The checks the request calls for were not shown to pass",
	}
	n := c.look(fake, done)
	if n.Kind != KindJev || n.Title != "Jev: not done" || n.Level != LevelImportant || n.Read {
		t.Fatalf("not done: %+v", n)
	}
	if len(n.Actions) != 2 || n.Actions[0].Effect != EffectSteer ||
		!strings.Contains(n.Actions[0].Text, "checks the request calls for") ||
		n.Actions[1].Effect != EffectDismiss {
		t.Errorf("actions: %+v", n.Actions)
	}
	c.Resolve(n.ID, n.Actions[0].Done())
	running := done
	running.Status = session.StatusRunning
	if n := c.look(fake, running); n == nil || n.Done != "Continued" || len(n.Actions) != 0 {
		t.Errorf("after Continue: %+v", n)
	}

	// a verdict on an older turn says nothing of the new one.
	next := endedAs(idle(sessID, "Add the parser"), "t2", event.Done, "")
	if n := c.look(fake, next); n.Kind != KindFinished || n.Jev != nil {
		t.Errorf("an old verdict on a new turn: %+v", n)
	}
	at.tick()
	verdict = &event.Verdict{Turn: "t2", Verdict: event.VerdictVerified, Time: at.now()}
	if n := c.look(fake, next); n.Kind != KindFinished || n.Jev == nil ||
		!strings.HasSuffix(n.Detail, "Jev verified the work") {
		t.Errorf("verified: %+v", n)
	}
}

// TestDismissedStatesStayDismissed keeps a dismissed notification away
// while its state holds, and raises the next state.
func TestDismissedStatesStayDismissed(t *testing.T) {
	c, fake, _ := newCenter(t)
	failed := endedAs(idle(sessID, "x"), "t1", event.Failed, "boom")
	n := c.look(fake, failed)
	if err := c.Dismiss(n.ID); err != nil {
		t.Fatal(err)
	}
	if n := c.look(fake, failed); n != nil {
		t.Errorf("a dismissed state came back: %+v", n)
	}
	if err := c.Dismiss(n.ID); err == nil {
		t.Error("dismissed twice")
	}
	if n := c.look(fake, endedAs(idle(sessID, "x"), "t2", event.Failed, "boom")); n == nil {
		t.Error("the next state stayed away")
	}
}

// TestSubagentsCountInTheirParent counts finished subagents in one slot
// of their parent, but only once the parent no longer waits for them.
func TestSubagentsCountInTheirParent(t *testing.T) {
	c, fake, _ := newCenter(t)
	parent := idle(parentID, "Review the design")
	parent.Status = session.StatusRunning
	fake.set(parent)
	child := endedAs(idle(childID, "Read the scheduler"), "t1", event.Done, "")
	child.Parent = &event.Parent{Session: parentID, Call: "c1"}
	if n := c.look(fake, child); n != nil {
		t.Errorf("a subagent has a slot of its own: %+v", n)
	}
	if _, ok := c.Get(SubagentSlot(parentID)); ok {
		t.Error("counted while the parent waits")
	}
	fake.set(idle(parentID, "Review the design"))
	c.look(fake, child)
	n, ok := c.Get(SubagentSlot(parentID))
	if !ok || n.Title != "Subagent finished" || n.Level != LevelQuiet ||
		n.Target.Session != parentID {
		t.Fatalf("one: %+v", n)
	}
	other := child
	other.ID = strings.Repeat("d", 32)
	c.look(fake, other)
	c.look(fake, other)
	if n, _ := c.Get(SubagentSlot(parentID)); n.Title != "2 subagents finished" {
		t.Errorf("two: %q", n.Title)
	}
}

// TestMachinesGoOfflineAfterTwoMisses reports a machine that stopped
// answering two discoveries in a row, and its return in the same slot;
// a machine never seen online is not news.
func TestMachinesGoOfflineAfterTwoMisses(t *testing.T) {
	c, _, at := newCenter(t)
	c.Machines(map[string]bool{"xps": true, "tokyo": false})
	c.Machines(map[string]bool{"tokyo": false})
	if _, ok := c.Get(MachineSlot("xps")); ok {
		t.Fatal("offline after one miss")
	}
	c.Machines(map[string]bool{"xps": false})
	n, ok := c.Get(MachineSlot("xps"))
	if !ok || n.Title != "xps went offline" || n.Level != LevelImportant {
		t.Fatalf("offline: %+v", n)
	}
	if _, ok := c.Get(MachineSlot("tokyo")); ok {
		t.Error("a machine that never answered went offline")
	}
	at.tick()
	c.Machines(map[string]bool{"xps": true})
	if n, _ := c.Get(MachineSlot("xps")); n.Title != "xps is back online" || n.Read {
		t.Errorf("back: %+v", n)
	}
}

// TestNotificationsSurviveARestart reads back what a center saved, and
// looks again at its sessions as it starts.
func TestNotificationsSurviveARestart(t *testing.T) {
	c, fake, _ := newCenter(t)
	n := c.look(fake, waiting(idle(sessID, "x"), "ap1"))
	c.save()
	again, err := New(c.path)
	if err != nil {
		t.Fatal(err)
	}
	got, ok := again.Get(n.ID)
	if !ok || got.State != n.State || got.Version != n.Version {
		t.Fatalf("after a restart: %+v", got)
	}
	// the restart ended the turn that waited.
	fake.set(endedAs(idle(sessID, "x"), "t1", event.Interrupted, ""))
	again.Sessions = fake
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() { again.Run(ctx); close(done) }()
	deadline := time.Now().Add(5 * time.Second)
	for {
		if _, ok := again.Get(n.ID); !ok {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("the stale approval stayed")
		}
		time.Sleep(10 * time.Millisecond)
	}
	cancel()
	<-done
}

// TestSubscribersHearEachChange delivers a snapshot, then each change in
// order, and drops a subscriber that falls too far behind.
func TestSubscribersHearEachChange(t *testing.T) {
	c, fake, _ := newCenter(t)
	sub := c.Subscribe()
	defer sub.Close()
	if len(sub.Snapshot.Notifications) != 0 {
		t.Fatalf("snapshot: %+v", sub.Snapshot)
	}
	c.look(fake, waiting(idle(sessID, "x"), "ap1"))
	running := idle(sessID, "x")
	running.Status = session.StatusRunning
	c.look(fake, running)
	if f := <-sub.C; f.Type != FrameUpsert || f.Notification.Kind != KindApproval {
		t.Errorf("first: %+v", f)
	}
	if f := <-sub.C; f.Type != FrameRemove || f.ID != SessionSlot(sessID) {
		t.Errorf("second: %+v", f)
	}
	slow := c.Subscribe()
	for i := range subscriberBuffer + 1 {
		c.look(fake, waiting(idle(sessID, "x"), "ap"+strings.Repeat("x", i)))
	}
	count := 0
	for range slow.C {
		count++
	}
	if count != subscriberBuffer {
		t.Errorf("a slow subscriber got %d frames before it was dropped", count)
	}
}

// TestQuestionsAnswerWithTheirOptions offers a simple question's first
// options as actions, and only opens a harder one.
func TestQuestionsAnswerWithTheirOptions(t *testing.T) {
	s := idle(sessID, "Pick a store")
	s.Status = session.StatusQuestion
	s.Question = &event.Question{ID: "q1", Questions: []event.Query{
		{
			Question: "Which store?",
			Options: []event.Option{
				{Title: "SQLite"},
				{Title: "Files"},
				{Title: "Memory"},
				{Title: "S3"},
				{Title: "Fifth"},
			},
		},
	}}
	n := FromSession(s, nil, nil)
	if n.Kind != KindQuestion || len(n.Actions) != 5 || n.Actions[1].Option != 1 ||
		n.Actions[1].Question != "q1" || n.Detail != "Pick a store: Which store?" {
		t.Errorf("simple: %+v", n)
	}
	s.Question.Questions[0].Multiple = true
	if n := FromSession(s, nil, nil); len(n.Actions) != 0 {
		t.Errorf("multiple: %+v", n.Actions)
	}
}

// TestMemoryProposalsCountInOneSlot raises the proposals' slot when a
// newer proposal opens and empties it when none is open.
func TestMemoryProposalsCountInOneSlot(t *testing.T) {
	c, _, _ := newCenter(t)
	c.Proposals(2, "p2", "Forget: the old build flag", Target{Repo: "github.com/c/ev"})
	n, ok := c.Get(MemorySlot)
	if !ok || n.Title != "2 memory proposals" || n.Kind != KindMemory || n.Read {
		t.Fatalf("open: %+v", n)
	}
	if len(n.Actions) != 1 || n.Actions[0].Effect != EffectOpen ||
		n.Target.Repo != "github.com/c/ev" {
		t.Fatalf("the proposals open where their cards show: %+v %+v", n.Actions, n.Target)
	}
	c.Read([]string{MemorySlot}, false)
	c.Proposals(1, "p2", "Forget: the old build flag", Target{Repo: "github.com/c/ev"})
	if n, _ := c.Get(MemorySlot); !n.Read || n.Title != "1 memory proposal" {
		t.Errorf("one decided: %+v", n)
	}
	c.Proposals(0, "", "", Target{})
	if _, ok := c.Get(MemorySlot); ok {
		t.Error("the slot stays with none open")
	}
}

// TestGoalsSpeakWhenTheyEnd stays quiet while a goal works, then says it
// paused, with Resume and Clear, or that Jev verified it.
func TestGoalsSpeakWhenTheyEnd(t *testing.T) {
	c, fake, at := newCenter(t)
	s := endedAs(idle(sessID, "x"), "t1", event.Done, "")
	s.Goal = &event.GoalState{
		ID:        "g",
		Objective: "Ship the parser",
		Status:    event.GoalWorking,
		Budget:    8,
		Used:      1,
	}
	if n := c.look(fake, s); n != nil {
		t.Fatalf("a working goal spoke: %+v", n)
	}
	at.tick()
	s.Goal.Status, s.Goal.Reason = event.GoalPaused, "Not confident either way"
	n := c.look(fake, s)
	if n == nil || n.Kind != KindGoal || n.Title != "Goal paused" || n.Level != LevelImportant ||
		len(n.Actions) != 2 || n.Actions[0].Effect != EffectResumeGoal {
		t.Fatalf("paused: %+v", n)
	}
	at.tick()
	s.Goal.Status, s.Goal.Used = event.GoalVerified, 2
	if n := c.look(fake, s); n == nil || n.Title != "Goal verified" ||
		n.Detail != "Ship the parser: Jev verified it after 2 turns" {
		t.Errorf("verified: %+v", n)
	}
}

func TestQuestionProjectionIsIndependent(t *testing.T) {
	s := idle(sessID, "test")
	s.Status = session.StatusQuestion
	s.Question = &event.Question{
		ID:     "q",
		CallID: "call",
		Questions: []event.Query{
			{
				Question: "Which?",
				Hint:     "Context",
				Options: []event.Option{
					{Title: "a"},
					{Title: "b", Recommended: true},
					{Title: "c"},
					{Title: "d"},
					{Title: "e"},
				},
			},
		},
	}
	n := FromSession(s, nil, nil)
	if n.Question == nil || n.Question.CallID != "call" ||
		n.Question.Questions[0].Hint != "Context" {
		t.Fatalf("question = %+v", n.Question)
	}
	if len(n.Actions) != 5 || n.Actions[0].Primary || !n.Actions[1].Primary {
		t.Fatalf("actions = %+v", n.Actions)
	}
	s.Question.Questions[0].Question = "changed"
	s.Question.Questions[0].Options[0].Title = "changed"
	if n.Question.Questions[0].Question != "Which?" ||
		n.Question.Questions[0].Options[0].Title != "a" {
		t.Fatal("projection aliases source")
	}
	c := clone(n)
	c.Question.Questions[0].Question = "clone changed"
	c.Question.Questions[0].Options[0].Title = "clone changed"
	if n.Question.Questions[0].Question != "Which?" ||
		n.Question.Questions[0].Options[0].Title != "a" {
		t.Fatal("clone aliases projection")
	}
	s.Question.Questions[0].Multiple = true
	s.Question.Questions[0].Options[2].Recommended = true
	n = FromSession(s, nil, nil)
	if len(n.Actions) != 0 || !n.Question.Questions[0].Multiple ||
		!n.Question.Questions[0].Options[2].Recommended {
		t.Fatalf("multiple = %+v", n)
	}
}
