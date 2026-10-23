package routine_test

import (
	"context"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

func TestWorkflowPendingObservationSurvivesTornHeaderRestart(t *testing.T) {
	for _, content := range []string{"", `{"type":"session","session":`} {
		t.Run(content, func(t *testing.T) {
			dir, cwd := t.TempDir(), t.TempDir()
			manager, err := session.NewManager(session.Deps{Dir: dir})
			if err != nil {
				t.Fatal(err)
			}
			t.Cleanup(func() { _ = manager.Shutdown() })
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
					Cwd:     cwd,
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
				Seen:    manager.WorkflowSeen,
			}
			targets, err := runs.Targets(t.Context())
			if err != nil || len(targets) != 1 {
				t.Fatalf("targets=%v err=%v", targets, err)
			}
			id := routine.ExecutionID(job.ID, targets[0].Marker)
			if err := os.WriteFile(
				filepath.Join(dir, id+".jsonl"),
				[]byte(content),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			if err := manager.Shutdown(); err != nil {
				t.Fatal(err)
			}
			m, err := session.NewManager(session.Deps{Dir: dir, Runtime: nil})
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
			_, err = m.CreateRun(
				id,
				cwd,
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
