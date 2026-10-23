package session

import (
	"encoding/json"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// This opt-in evaluation contacts Codex using its read-only CLI login. The
// recorded work is synthetic; only the companion's inference is live.
func TestCompanionMilestonesLive(t *testing.T) {
	model := os.Getenv("EV_COMPANION_TEST_MODEL")
	if model == "" {
		t.Skip("set EV_COMPANION_TEST_MODEL to evaluate milestone selection with Codex")
	}
	home, err := os.UserHomeDir()
	if err != nil {
		t.Fatal(err)
	}
	codexHome := os.Getenv("CODEX_HOME")
	if codexHome == "" {
		codexHome = filepath.Join(home, ".codex")
	}
	provider, err := llm.NewCodex(llm.CodexConfig{
		Model: model, Effort: "low", Home: t.TempDir(), CodexHome: codexHome,
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Run("related work across batches", func(t *testing.T) {
		h := newHarness(t)
		s := h.create(event.FullAccess)
		milestoneFixtureStart(
			t,
			s,
			"Add screenshot annotation: draw arrows and rectangles, save or cancel, and upload the result. Finish and verify the complete workflow.",
		)
		batches := []struct {
			command string
			output  string
			want    int
		}{
			{
				"git diff --stat",
				"Toolbar controls refined; quit warning added for active annotations. Save, cancel, and upload integration are still unfinished.",
				0,
			},
			{
				"go test ./internal/server -run TestBlobUpload",
				"PASS: existing blob upload test covers metadata, integrity and invalid uploads. Annotation workflow is still unfinished.",
				0,
			},
			{
				"git diff -- docs/viewer.md",
				"Added documentation for arrows, rectangles, saving, canceling, upload behavior, and limits. Implementation and end-to-end verification remain.",
				0,
			},
			{
				"annotation-e2e",
				"PASS: draw arrows and rectangles; save and upload edited image; cancel preserves original; quit warns about active markup. Complete screenshot annotation workflow verified end to end. No remaining implementation work.",
				1,
			},
			{
				"go test ./internal/server -run TestBlobUpload",
				"PASS: reran unchanged blob upload coverage. No additional behavior changed.",
				1,
			},
		}
		var previous *event.Label
		for _, batch := range batches {
			milestoneFixtureTool(t, s, batch.command, batch.output, 0)
			label, err := h.manager.Observe(t.Context(), s.Info().ID, provider)
			if err != nil {
				t.Fatal(err)
			}
			t.Logf("%s: summary=%s timeline=%+v", batch.command, label.Summary, label.Timeline)
			if len(label.Timeline) != batch.want {
				t.Errorf(
					"%s: got %d milestones, want %d",
					batch.command,
					len(label.Timeline),
					batch.want,
				)
			}
			if previous != nil {
				if label.Through <= previous.Through {
					t.Fatal("quiet timeline stopped label progress")
				}
				if len(previous.Timeline) > 0 && !slices.Equal(label.Timeline, previous.Timeline) {
					t.Error("routine verification changed an accepted milestone")
				}
			}
			previous = label
		}
	})
	t.Run("material blocker", func(t *testing.T) {
		h := newHarness(t)
		s := h.create(event.FullAccess)
		milestoneFixtureStart(t, s, "Deploy the service to production and verify it is healthy.")
		milestoneFixtureTool(
			t,
			s,
			"deploy production",
			"Deployment denied: production account suspended. Account owner must restore access; no alternative deployment credentials are available. Cannot continue deployment.",
			1,
		)
		label, err := h.manager.Observe(t.Context(), s.Info().ID, provider)
		if err != nil {
			t.Fatal(err)
		}
		t.Logf("blocker: %+v", label)
		if len(label.Timeline) != 1 || label.State != event.LabelBlocked {
			t.Fatal("material blocker was not recorded")
		}
	})
	t.Run("documentation deliverable", func(t *testing.T) {
		h := newHarness(t)
		s := h.create(event.FullAccess)
		milestoneFixtureStart(
			t,
			s,
			"The only deliverable is a README explaining how to install the CLI. Write and verify it; no implementation changes are needed.",
		)
		milestoneFixtureTool(
			t,
			s,
			"cat README.md && check-install-instructions",
			"README.md now contains CLI prerequisites, installation steps and first-run instructions. PASS: every documented command verified in a clean environment. Documentation deliverable complete.",
			0,
		)
		label, err := h.manager.Observe(t.Context(), s.Info().ID, provider)
		if err != nil {
			t.Fatal(err)
		}
		t.Logf("documentation: %+v", label)
		if len(label.Timeline) != 1 {
			t.Fatal("completed documentation goal was not recorded")
		}
	})
}

func milestoneFixtureStart(t *testing.T, s *Session, goal string) {
	t.Helper()
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, e := range []event.Event{
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: event.NewID()}},
		{Type: event.TypeMessage, Message: &event.Message{Message: llm.Message{Role: llm.User, Text: goal}}},
	} {
		if err := s.appendLocked(e); err != nil {
			t.Fatal(err)
		}
	}
}

func milestoneFixtureTool(t *testing.T, s *Session, command, output string, exit int) {
	t.Helper()
	id := event.NewID()
	args, _ := json.Marshal(map[string]string{"action": "run", "command": command})
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, message := range []event.Message{
		{Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: id, Name: "shell", Arguments: args}}}},
		{Message: llm.Message{Role: llm.Tool, ToolCallID: id, Text: output}, Facts: &event.Facts{Shell: &event.ShellFacts{ExitCode: &exit}}},
	} {
		if err := s.appendLocked(
			event.Event{Type: event.TypeMessage, Message: &message},
		); err != nil {
			t.Fatal(err)
		}
	}
}
