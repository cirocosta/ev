package session

import (
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestClaudePlanningPreparePersistsAfterSkillsAndCompaction(t *testing.T) {
	h := newClaudeHarness(t, replyScenario)
	writeSkill(t, filepath.Join(h.dir, "skills"), "review", "PLANNING_REVIEW_BODY")
	s := h.create(event.FullAccess)
	s.Claim("a")
	if err := s.SetPlanning("a", true); err != nil {
		t.Fatal(err)
	}
	sub := subscribe(t, s)
	run := func(text string) {
		t.Helper()
		submit(t, s, "a", event.Queue, text)
		if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
			t.Fatalf("turn = %+v", end)
		}
	}
	guidance := planningContext(".ev.local/plans/" + s.Info().ID + ".md")
	run("use $review to plan this change")
	assertPlanning := func(want string) {
		t.Helper()
		got := messages(s)
		skill, plan := -1, -1
		for i, m := range got {
			if strings.Contains(m.Text, "PLANNING_REVIEW_BODY") {
				skill = i
			}
			if m.Planning {
				plan = i
			}
		}
		if skill < 0 || plan <= skill || got[plan].Text != want || got[plan].Role != llm.User {
			t.Fatalf("persisted context = %+v", got)
		}
		_, input := h.run(countType(s, event.TypeTurnEnd) - 1)
		if n := strings.Count(input, want); n != 1 {
			t.Fatalf("Claude input has %d copies of current planning guidance: %s", n, input)
		}
	}
	assertPlanning(guidance)
	s.mu.Lock()
	err := (&turn{s: s}).compactedLocked(event.Compact{Summary: "earlier planning"}, 0)
	s.mu.Unlock()
	if err != nil {
		t.Fatal(err)
	}
	run("continue the plan")
	assertPlanning(guidance)
	s.mu.Lock()
	var active int
	for _, m := range s.state.Messages[s.state.Compact.Start:] {
		if m.Planning && m.Text == guidance {
			active++
		}
	}
	s.mu.Unlock()
	if active != 1 {
		t.Fatalf("active planning messages after compaction = %d", active)
	}
	if err := s.SetPlanning("a", false); err != nil {
		t.Fatal(err)
	}
	run("now discuss the next step")
	assertPlanning(normalPlanningContext)
	subReplay, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer subReplay.Close()
	var replay event.State
	for _, e := range subReplay.Replay {
		if err := replay.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if replay.Planning == nil || replay.Planning.Enabled {
		t.Fatalf("replayed mode = %+v", replay.Planning)
	}
	var last string
	for _, m := range replay.Messages {
		if m.Planning {
			last = m.Text
		}
	}
	if last != normalPlanningContext {
		t.Fatalf("replayed guidance = %q", last)
	}
}
