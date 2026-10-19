package session

import (
	"context"
	"os"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// a turn that queued input starts after another turn checks the managed
// workspace too: it may have broken while the first turn ran.
func TestContinuationTurnChecksTheWorkspace(t *testing.T) {
	m, _, request, _ := managedManager(t)
	started, release := make(chan struct{}), make(chan struct{})
	model := &fake{steps: []step{hold("first", started, release), say("second")}}
	m.deps.Provider = func(event.Settings) (llm.Provider, error) { return model, nil }
	m.deps.Window = func(string) int { return 100000 }
	s, err := m.CreateProject(context.Background(), request, os.Environ())
	if err != nil {
		t.Fatal(err)
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	<-started
	submit(t, s, "a", event.Queue, "second")
	cwd := s.Info().Cwd
	if err := os.Rename(cwd, cwd+".missing"); err != nil {
		t.Fatal(err)
	}
	close(release)
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
		t.Fatalf("first turn: %+v", end)
	}
	end := await(t, sub, event.TypeTurnEnd).TurnEnd
	if end.Status != event.Failed || !strings.Contains(end.Error, "workspace") {
		t.Fatalf("second turn ran in a broken workspace: %+v", end)
	}
}
