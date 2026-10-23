package host

import (
	"bytes"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

func TestStartWorkflowUsesAskAndDurableInput(t *testing.T) {
	dir := t.TempDir()
	manager, err := session.NewManager(
		session.Deps{
			Dir:     dir,
			Runtime: func(event.Settings) (agent.Runtime, error) { return nil, errors.New("fixture has no model") },
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	job := routine.Job{
		ID:     event.NewID(),
		RunID:  event.NewID(),
		Name:   "Workflow",
		Prompt: "Inspect",
		Cwd:    t.TempDir(),
		Source: &event.WorkflowSource{Kind: "github", ID: "owner/repo#1", Version: "sha"},
	}
	id, err := startRun(manager, event.Settings{Permissions: event.FullAccess}, job)
	if err != nil {
		t.Fatal(err)
	}
	if id != job.RunID {
		t.Fatal("unstable execution identity")
	}
	data, err := os.ReadFile(filepath.Join(dir, id+".jsonl"))
	if err != nil {
		t.Fatal(err)
	}
	var first event.Event
	if err := json.Unmarshal(bytes.Split(data, []byte("\n"))[0], &first); err != nil {
		t.Fatal(err)
	}
	if first.Session.Settings.Permissions != event.Ask {
		t.Fatal("workflow inherited full access")
	}
	run := first.Session.Routine
	if run.Input == nil || run.Source == nil || run.Input.ID != routine.WorkflowInput(job).ID {
		t.Fatalf("missing durable provenance: %+v", run)
	}
	if again, err := startRun(manager, event.Settings{}, job); err != nil || again != id {
		t.Fatalf("retry %s %v", again, err)
	}
}
