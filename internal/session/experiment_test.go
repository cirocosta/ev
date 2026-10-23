package session

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

func TestExperimentJournalsPredictionBeforeExecutionAndRecoversObservation(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	path := filepath.Join(h.manager.deps.Dir, s.Info().ID+".jsonl")
	const hypothesis = "experiment-hypothesis-before-execution"
	args, err := json.Marshal(map[string]any{
		"hypothesis": hypothesis,
		"expected":   "The journal already contains the prediction.",
		"command": fmt.Sprintf(
			"grep -Fq '%s' '%s' && printf 'prediction recorded\\n'",
			hypothesis,
			path,
		),
	})
	if err != nil {
		t.Fatal(err)
	}
	h.model.steps = []step{
		call(tool.ExperimentTool, string(args)),
		say("The observation supports the hypothesis."),
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "Run an experiment")
	if end := await(t, sub, event.TypeTurnEnd); end.TurnEnd.Status != event.Done {
		t.Fatalf("end=%+v", end.TurnEnd)
	}
	if !slices.ContainsFunc(
		h.model.request(0).Tools,
		func(spec llm.ToolSpec) bool { return spec.Name == tool.ExperimentTool },
	) {
		t.Fatal("experiment schema was not advertised")
	}
	messages := h.model.request(1).Messages
	result := messages[len(messages)-1]
	var observation shell.Observation
	if err := json.Unmarshal([]byte(result.Text), &observation); err != nil {
		t.Fatal(err)
	}
	if observation.ExitCode == nil || *observation.ExitCode != 0 ||
		observation.Output != "prediction recorded\n" {
		t.Fatalf("observation=%+v", observation)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: native(h.model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	recovered, err := manager.Get(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	recovered.mu.Lock()
	defer recovered.mu.Unlock()
	foundCall, foundResult := false, false
	for _, m := range recovered.state.Messages {
		for _, c := range m.ToolCalls {
			if c.Name == tool.ExperimentTool && string(c.Arguments) == string(args) {
				foundCall = true
			}
		}
		if m.Role == llm.Tool && m.Text == result.Text {
			foundResult = true
		}
	}
	if !foundCall || !foundResult {
		t.Fatalf("recovery lost experiment: call=%v result=%v", foundCall, foundResult)
	}
}

func TestExperimentApprovalDenialDoesNotExecute(t *testing.T) {
	const args = `{"hypothesis":"A marker can be created.","expected":"The marker exists.","command":"printf marker > experiment-marker"}`
	h := newHarness(t, call(tool.ExperimentTool, args), say("The experiment was denied."))
	s := h.create(event.Ask)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "Consider an experiment")
	approval := await(t, sub, event.TypeApproval).Approval
	if approval.Tool != tool.ExperimentTool ||
		!strings.Contains(approval.Effect, "experiment-marker") {
		t.Fatalf("approval=%+v", approval)
	}
	if err := s.Decide("a", event.Decision{Approval: approval.ID}); err != nil {
		t.Fatal(err)
	}
	await(t, sub, event.TypeTurnEnd)
	if _, err := os.Stat(filepath.Join(h.dir, "experiment-marker")); !os.IsNotExist(err) {
		t.Fatalf("denied experiment ran: %v", err)
	}
	if len(s.shells.List()) != 0 {
		t.Fatal("denied experiment started a process")
	}
}

func TestNativeChildOffersExperiment(t *testing.T) {
	h := newHarness(t, func(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
		if !slices.ContainsFunc(
			r.Tools,
			func(spec llm.ToolSpec) bool { return spec.Name == tool.ExperimentTool },
		) {
			t.Error("child has no experiment tool")
		}
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: "ready"}}, nil
	})
	s := h.createChild(event.FullAccess, &event.Parent{Session: event.NewID(), Call: "parent-call"})
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "Inspect tools")
	await(t, sub, event.TypeTurnEnd)
}
