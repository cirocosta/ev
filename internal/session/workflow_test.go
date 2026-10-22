package session

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
)

func TestWorkflowRecoversCommittedInputWithoutDefinition(t *testing.T) {
	h := newHarness(t, say("done"))
	input := event.Input{ID: event.NewID(), Text: "committed instructions", Mode: event.Queue}
	id := event.NewID()
	s, err := h.manager.CreateRun(
		id,
		h.dir,
		os.Environ(),
		event.Settings{Model: "fake", Permissions: event.Ask},
		&event.RoutineRun{ID: event.NewID(), Name: "deleted workflow", Input: &input},
	)
	if err != nil {
		t.Fatal(err)
	}
	if !s.WorkflowActive() {
		t.Fatal("committed missing input is not active")
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: h.manager.deps.Runtime})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	loaded, err := m.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	sub := subscribe(t, loaded)
	defer sub.Close()
	if err := m.RecoverWorkflows(context.Background()); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if loaded.WorkflowActive() {
		t.Fatal("idle completed run still active")
	}
	if err := m.RecoverWorkflows(context.Background()); err != nil {
		t.Fatal(err)
	}
	loaded.mu.Lock()
	defer loaded.mu.Unlock()
	count := 0
	for _, e := range loaded.events {
		if e.Input != nil && e.Input.ID == input.ID {
			count++
		}
	}
	if count != 1 {
		t.Fatalf("input persisted %d times", count)
	}
}

func TestWorkflowDoesNotResurrectClosedRun(t *testing.T) {
	s := &Session{}
	s.state.Closed = true
	s.state.Session.Routine = &event.RoutineRun{
		Input: &event.Input{ID: event.NewID(), Text: "never submit"},
	}
	if err := s.RecoverWorkflowInput(); err != nil {
		t.Fatal(err)
	}
	if s.WorkflowActive() {
		t.Fatal("closed run is active")
	}
}

func TestArchiveWorkflowExcludesAutomationAncestry(t *testing.T) {
	infos := map[string]Info{
		"run":        {ID: "run", Routine: &event.RoutineRun{ID: "workflow"}},
		"child":      {ID: "child", Parent: &event.Parent{Session: "run"}},
		"grandchild": {ID: "grandchild", Parent: &event.Parent{Session: "child"}},
		"human":      {ID: "human"},
		"fork":       {ID: "fork", Fork: &event.Fork{Session: "run"}},
	}
	for _, id := range []string{"run", "child", "grandchild", "fork"} {
		if !automationAncestor(infos[id], infos) {
			t.Errorf("included %s", id)
		}
	}
	if automationAncestor(infos["human"], infos) {
		t.Fatal("human session excluded")
	}
}

func TestArchiveWorkflowRequiresCompleteCleanupAndApprovedFilters(t *testing.T) {
	m, _, request, _ := managedManager(t)
	s, err := m.CreateProject(t.Context(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(s.Info().Cwd, "dirty"),
		[]byte("work"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	review := &event.ArchiveReview{
		Summary:  "Approved learning",
		Labels:   []string{"go"},
		Learning: true,
	}
	if err := m.ArchiveReviewed(t.Context(), request.ID, "owner", review, false); err == nil {
		t.Fatal("dirty cleanup succeeded")
	}
	sources, err := m.ArchiveWorkflowSources(nil, false)
	if err != nil || len(sources) != 0 {
		t.Fatalf("pending sources: %v %v", sources, err)
	}
	if err := m.ArchiveReviewed(t.Context(), request.ID, "owner", review, true); err != nil {
		t.Fatal(err)
	}
	sources, err = m.ArchiveWorkflowSources([]string{"go"}, true)
	if err != nil || len(sources) != 1 {
		t.Fatalf("complete sources: %v %v", sources, err)
	}
	if sources[0].Summary != review.Summary || sources[0].Record == "" ||
		!sources[0].Time.Equal(s.Info().Review.Time) {
		t.Fatal(sources[0])
	}
	sources, err = m.ArchiveWorkflowSources([]string{"other"}, true)
	if err != nil || len(sources) != 0 {
		t.Fatalf("filter: %v %v", sources, err)
	}
}

func TestWorkflowRecoveryDoesNotLoadSettledHistory(t *testing.T) {
	h := newHarness(t, say("done"))
	workflow := event.NewID()
	create := func() (*Session, event.Input) {
		t.Helper()
		input := event.Input{ID: event.NewID(), Text: "dispatch", Mode: event.Queue}
		s, err := h.manager.CreateRun(
			event.NewID(),
			h.dir,
			os.Environ(),
			event.Settings{Model: "fake"},
			&event.RoutineRun{ID: workflow, Input: &input},
		)
		if err != nil {
			t.Fatal(err)
		}
		return s, input
	}
	for range 12 {
		s, _ := create()
		if err := s.Close("test"); err != nil {
			t.Fatal(err)
		}
		completed, input := create()
		sub := subscribe(t, completed)
		if err := completed.Submit("routine", input); err != nil {
			t.Fatal(err)
		}
		await(t, sub, event.TypeTurnEnd)
		sub.Close()
	}
	pending, _ := create()
	pendingID := pending.Info().ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: h.manager.deps.Runtime})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	if !m.WorkflowActive(workflow) {
		t.Fatal("missing pending projection")
	}
	if len(m.sessions) != 0 {
		t.Fatal("active detection loaded journals")
	}
	if err := m.RecoverWorkflows(t.Context()); err != nil {
		t.Fatal(err)
	}
	if len(m.sessions) != 1 || m.sessions[pendingID] == nil {
		t.Fatalf("loaded %d journals; want only pending", len(m.sessions))
	}
}

func TestWorkflowRecoveryIsolatesMissingDirectory(t *testing.T) {
	h := newHarness(t, say("done"))
	missing := t.TempDir()
	badID, goodID := event.NewID(), event.NewID()
	badWorkflow, goodWorkflow := event.NewID(), event.NewID()
	for _, run := range []struct{ id, cwd, workflow string }{{badID, missing, badWorkflow}, {goodID, h.dir, goodWorkflow}} {
		input := event.Input{ID: event.NewID(), Text: "recover me", Mode: event.Queue}
		if _, err := h.manager.CreateRun(
			run.id,
			run.cwd,
			os.Environ(),
			event.Settings{Model: "fake", Permissions: event.Ask},
			&event.RoutineRun{ID: run.workflow, Input: &input},
		); err != nil {
			t.Fatal(err)
		}
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(missing); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: h.manager.deps.Runtime})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	err = m.RecoverWorkflows(t.Context())
	failures, ok := err.(WorkflowRecoveryErrors)
	if !ok || len(failures) != 1 || failures[badWorkflow] == nil {
		t.Fatalf("recovery failures: %v", err)
	}
	if !m.WorkflowActive(badWorkflow) {
		t.Fatal("failed pending run not fenced")
	}
	good, err := m.Get(goodID)
	if err != nil {
		t.Fatal(err)
	}
	good.mu.Lock()
	seen := good.state.Seen(good.state.Session.Routine.Input.ID)
	good.mu.Unlock()
	if !seen {
		t.Fatal("unrelated pending dispatch was not recovered")
	}
}

func TestWorkflowSeenRequiresCommittedHeader(t *testing.T) {
	for _, content := range []string{"", `{"type":"session","session":`, `{"type":"session"}`} {
		t.Run(content, func(t *testing.T) {
			h := newHarness(t, say("done"))
			id := event.NewID()
			if err := os.WriteFile(
				filepath.Join(h.manager.deps.Dir, id+".jsonl"),
				[]byte(content),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			if h.manager.WorkflowSeen(id) {
				t.Fatal("uncommitted header acknowledged")
			}
			_, err := h.manager.CreateRun(
				id,
				h.dir,
				os.Environ(),
				event.Settings{Model: "fake", Permissions: event.Ask},
				&event.RoutineRun{ID: event.NewID()},
			)
			if err != nil {
				t.Fatal(err)
			}
			if !h.manager.WorkflowSeen(id) {
				t.Fatal("committed header not acknowledged")
			}
		})
	}
}

func TestWorkflowPendingObservationSurvivesTornHeaderRestart(t *testing.T) {
	for _, content := range []string{"", `{"type":"session","session":`} {
		t.Run(content, func(t *testing.T) {
			h := newHarness(t, say("done"))
			now := time.Now()
			jobs, err := routine.LoadJobs(filepath.Join(t.TempDir(), "jobs.json"))
			if err != nil {
				t.Fatal(err)
			}
			job, err := jobs.Put(
				t.Context(),
				routine.Job{
					ID:      event.NewID(),
					Name:    "review",
					Prompt:  "review",
					Cwd:     h.dir,
					Enabled: true,
					Trigger: routine.Trigger{Kind: "github", Repository: "o/r"},
				},
				now,
			)
			if err != nil {
				t.Fatal(err)
			}
			storeDir := t.TempDir()
			sources := func(context.Context, routine.Job) ([]event.WorkflowSource, error) {
				return []event.WorkflowSource{
					{Kind: "github", ID: "o/r#1", Version: "A", Time: now.Add(time.Second)},
				}, nil
			}
			runs := &routine.Runs{
				Jobs:    jobs,
				Store:   routine.NewStore(storeDir),
				Sources: sources,
				Seen:    h.manager.WorkflowSeen,
			}
			targets, err := runs.Targets(t.Context())
			if err != nil || len(targets) != 1 {
				t.Fatalf("targets=%v err=%v", targets, err)
			}
			id := routine.ExecutionID(job.ID, targets[0].Marker)
			if err := os.WriteFile(
				filepath.Join(h.manager.deps.Dir, id+".jsonl"),
				[]byte(content),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			if err := h.manager.Shutdown(); err != nil {
				t.Fatal(err)
			}
			m, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: h.manager.deps.Runtime})
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = m.Shutdown() })
			runs = &routine.Runs{
				Jobs:    jobs,
				Store:   routine.NewStore(storeDir),
				Sources: sources,
				Seen:    m.WorkflowSeen,
			}
			retry, err := runs.Targets(t.Context())
			if err != nil || len(retry) != 1 || retry[0].Marker != targets[0].Marker {
				t.Fatalf("lost pending after restart: %v %v", retry, err)
			}
			if len(m.sessions) != 0 {
				t.Fatal("seen loaded history")
			}
			_, err = m.CreateRun(
				id,
				h.dir,
				os.Environ(),
				event.Settings{Model: "fake", Permissions: event.Ask},
				&event.RoutineRun{ID: job.ID},
			)
			if err != nil {
				t.Fatal(err)
			}
			settled, err := runs.Targets(t.Context())
			if err != nil || len(settled) != 0 {
				t.Fatalf("valid header not acknowledged: %v %v", settled, err)
			}
		})
	}
}
