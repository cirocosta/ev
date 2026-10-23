package server

import (
	"context"
	"net/http"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
)

func TestWorkflowAPIShowsPollingErrorsAndRejectsRunNow(t *testing.T) {
	manager, _ := newManager(t)
	jobs, err := routine.LoadJobs(filepath.Join(t.TempDir(), "jobs.json"))
	if err != nil {
		t.Fatal(err)
	}
	results := routine.NewStore(t.TempDir())
	runs := &routine.Runs{Jobs: jobs, Store: results}
	h := Handler(
		Config{
			Sessions: manager,
			Results:  results,
			Routines: &RoutinesConfig{Jobs: jobs, Runs: runs},
		},
		true,
		"",
	)
	job := routine.Job{
		ID:      event.NewID(),
		Name:    "Jira",
		Prompt:  "Inspect",
		Cwd:     t.TempDir(),
		Enabled: true,
		Trigger: routine.Trigger{Kind: "jira", JQL: "project = A"},
	}
	if w := post(t, h, "/v1/routines", job); w.Code != http.StatusOK {
		t.Fatalf("put %d %s", w.Code, w.Body)
	}
	if w := post(
		t,
		h,
		"/v1/routines/run",
		RoutineRequest{ID: job.ID},
	); w.Code != http.StatusBadRequest {
		t.Fatalf("run %d %s", w.Code, w.Body)
	}
	if err := results.Put(
		context.Background(),
		routine.Result{
			Routine: routine.JobsName,
			Target:  job.ID,
			Time:    time.Now(),
			Error:   "configure JIRA_ACCESS_TOKEN",
		},
	); err != nil {
		t.Fatal(err)
	}
	handler := &handler{config: Config{Results: results}}
	view := handler.view(&RoutinesConfig{Runs: runs}, job)
	if view.Last == nil || view.Last.Error != "configure JIRA_ACCESS_TOKEN" || view.Next != nil {
		t.Fatalf("view %+v", view)
	}
}
