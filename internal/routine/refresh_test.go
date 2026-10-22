package routine

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/session"
)

const freshReply = `{"label":{"title":"Fresh","summary":"Updated","description":"Goal","state":"done","next":""},"milestones":[]}`

// oldLog is a valid idle root; age must not strand unobserved source activity.
func oldLog(t *testing.T, dir, id string) {
	t.Helper()
	at := time.Now().Add(-365 * 24 * time.Hour)
	events := []event.Event{
		{
			Seq:     1,
			Time:    at,
			Type:    event.TypeSession,
			Session: &event.Session{ID: id, Cwd: t.TempDir()},
		},
		{Seq: 2, Time: at, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "turn"}},
		{
			Seq:     3,
			Time:    at,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.User, Text: "fix bug"}},
		},
		{
			Seq:     4,
			Time:    at,
			Type:    event.TypeTurnEnd,
			TurnEnd: &event.TurnEnd{ID: "turn", Status: event.Done},
		},
	}
	var log []byte
	for _, e := range events {
		line, err := json.Marshal(e)
		if err != nil {
			t.Fatal(err)
		}
		log = append(log, append(line, '\n')...)
	}
	path := filepath.Join(dir, id+".jsonl")
	if err := os.WriteFile(path, log, 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Chtimes(path, at, at); err != nil {
		t.Fatal(err)
	}
}

type gate struct {
	calls   atomic.Int32
	started chan struct{}
	release chan struct{}
}

func newGate() *gate        { return &gate{started: make(chan struct{}, 16), release: make(chan struct{})} }
func (*gate) Model() string { return "gate" }
func (g *gate) Complete(ctx context.Context, _ llm.Request, _ llm.Stream) (llm.Response, error) {
	g.calls.Add(1)
	g.started <- struct{}{}
	select {
	case <-g.release:
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: freshReply}}, nil
	case <-ctx.Done():
		return llm.Response{}, ctx.Err()
	}
}

func labelScheduler(t *testing.T, dir string, provider llm.Provider) *Scheduler {
	t.Helper()
	manager, err := session.NewManager(session.Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	return &Scheduler{
		Routines: []Routine{
			&Label{
				Sessions: manager,
				Provider: func() (llm.Provider, error) { return provider, nil },
			},
		},
		Store:  NewStore(t.TempDir()),
		Budget: 10,
	}
}

func TestRefreshOldRootAndUnchangedCostsNoCall(t *testing.T) {
	dir, id := t.TempDir(), event.NewID()
	oldLog(t, dir, id)
	g := newGate()
	close(g.release)
	s := labelScheduler(t, dir, g)
	l := s.labelRoutine()
	if targets, err := l.Targets(context.Background()); err != nil || len(targets) != 1 {
		t.Fatalf("old backlog: %v, %v", targets, err)
	}
	for range 3 {
		got, err := s.RefreshLabel(context.Background(), id)
		if err != nil || got.Title != "Fresh" || got.Through == 0 {
			t.Fatalf("refresh: %+v, %v", got, err)
		}
	}
	if g.calls.Load() != 1 {
		t.Fatalf("%d calls for unchanged root", g.calls.Load())
	}
	if targets, err := l.Targets(context.Background()); err != nil || len(targets) != 0 {
		t.Fatalf("observer self-loop: %v, %v", targets, err)
	}
	// Scheduling cache loss cannot regenerate already accepted evidence.
	s.Store = NewStore(t.TempDir())
	if _, err := s.RefreshLabel(context.Background(), id); err != nil || g.calls.Load() != 1 {
		t.Fatalf("cache loss: %d calls, %v", g.calls.Load(), err)
	}
}

func TestRefreshFailureKeepsCoverageAndRetries(t *testing.T) {
	dir, id := t.TempDir(), event.NewID()
	oldLog(t, dir, id)
	s := labelScheduler(t, dir, &model{reply: "invalid"})
	for range 2 {
		if _, err := s.RefreshLabel(context.Background(), id); err == nil {
			t.Fatal("accepted invalid reply")
		}
	}
	root, err := s.labelRoutine().Sessions.Get(id)
	if err != nil || root.Info().Label != nil {
		t.Fatalf("failed coverage: %v, %v", root, err)
	}
	result, err := s.Store.Get(LabelName, id)
	if err != nil || result == nil || result.Error == "" || len(result.Data) != 0 {
		t.Fatalf("failure: %+v %v", result, err)
	}
}

func pendingLabel(t *testing.T, dir, id string) {
	t.Helper()
	oldLog(t, dir, id)
	g := newGate()
	close(g.release)
	first := labelScheduler(t, dir, g)
	if _, err := first.RefreshLabel(context.Background(), id); err != nil {
		t.Fatal(err)
	}
	if err := first.labelRoutine().Sessions.Shutdown(); err != nil {
		t.Fatal(err)
	}
	// simulate a durable companion reply whose root publication was lost.
	path := filepath.Join(dir, id+".jsonl")
	log, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Split(strings.TrimSpace(string(log)), "\n")
	if !strings.Contains(lines[len(lines)-1], `"type":"observation"`) {
		t.Fatal("missing observation to simulate interrupted publication")
	}
	if err := os.WriteFile(
		path,
		[]byte(strings.Join(lines[:len(lines)-1], "\n")+"\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
}

func TestPendingPublicationNeedsNeitherProviderNorBudget(t *testing.T) {
	dir, id := t.TempDir(), event.NewID()
	pendingLabel(t, dir, id)
	recovered := labelScheduler(t, dir, nil)
	recovered.Budget = 0
	recovered.labelRoutine().Provider = func() (llm.Provider, error) {
		t.Fatal("pending publication acquired a model provider")
		return nil, errors.New("unavailable")
	}
	label, err := recovered.RefreshLabel(context.Background(), id)
	if err != nil || label.Title != "Fresh" || len(recovered.runs) != 0 {
		t.Fatalf("pending recovery: %+v, %v, spent %d", label, err, len(recovered.runs))
	}
}

func TestScheduledRecoveryPassesRootsWithoutInferenceBudget(t *testing.T) {
	dir, pending, fresh := t.TempDir(), event.NewID(), event.NewID()
	pendingLabel(t, dir, pending)
	oldLog(t, dir, fresh)
	g := newGate()
	close(g.release)
	s := labelScheduler(t, dir, g)
	s.Budget = 0
	targets, err := s.labelRoutine().Targets(context.Background())
	if err != nil || len(targets) != 2 || targets[0].ID != fresh {
		t.Fatalf("target ordering: %+v %v", targets, err)
	}
	s.Tick(context.Background())
	info, err := s.labelRoutine().Sessions.Describe(pending)
	if err != nil || info.Label == nil || info.Label.Title != "Fresh" {
		t.Fatalf("budget blocked paid publication: %+v %v", info.Label, err)
	}
	if g.calls.Load() != 0 || len(s.runs) != 0 {
		t.Fatal("pending recovery spent inference budget")
	}
}

func TestManualRefreshRespectsHourlyBudget(t *testing.T) {
	dir := t.TempDir()
	ids := []string{event.NewID(), event.NewID()}
	for _, id := range ids {
		oldLog(t, dir, id)
	}
	g := newGate()
	close(g.release)
	s := labelScheduler(t, dir, g)
	s.Budget = 1
	if _, err := s.RefreshLabel(context.Background(), ids[0]); err != nil {
		t.Fatal(err)
	}
	if _, err := s.RefreshLabel(
		context.Background(),
		ids[1],
	); err == nil ||
		!strings.Contains(err.Error(), "budget") {
		t.Fatalf("budget: %v", err)
	}
	if _, err := s.RefreshLabel(context.Background(), ids[0]); err != nil || g.calls.Load() != 1 {
		t.Fatalf("no-op costs budget: %v", err)
	}
}

func TestRefreshesOfOneSessionShareOneModelCall(t *testing.T) {
	dir, id := t.TempDir(), event.NewID()
	oldLog(t, dir, id)
	g := newGate()
	s := labelScheduler(t, dir, g)
	gone, leave := context.WithCancel(context.Background())
	var wg sync.WaitGroup
	errs := make([]error, 3)
	for i := range errs {
		ctx := context.Background()
		if i == 0 {
			ctx = gone
		}
		wg.Go(func() { _, errs[i] = s.RefreshLabel(ctx, id) })
	}
	<-g.started
	leave()
	close(g.release)
	wg.Wait()
	if g.calls.Load() != 1 || errs[1] != nil || errs[2] != nil {
		t.Fatalf("%d calls, errors %v", g.calls.Load(), errs)
	}
}

func TestRefreshWaitsForScheduledRun(t *testing.T) {
	dir, scheduled, asked := t.TempDir(), event.NewID(), event.NewID()
	oldLog(t, dir, scheduled)
	g := newGate()
	s := labelScheduler(t, dir, g)
	ticked := make(chan struct{})
	go func() { defer close(ticked); s.Tick(context.Background()) }()
	<-g.started
	oldLog(t, dir, asked)
	short, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if _, err := s.RefreshLabel(short, asked); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("refresh: %v", err)
	}
	if g.calls.Load() != 1 {
		t.Fatal("parallel inference")
	}
	close(g.release)
	<-ticked
	if _, err := s.RefreshLabel(context.Background(), asked); err != nil {
		t.Fatal(err)
	}
	if g.calls.Load() != 2 {
		t.Fatalf("%d calls", g.calls.Load())
	}
}

func TestCanceledRunKeepsLastResult(t *testing.T) {
	dir, id := t.TempDir(), event.NewID()
	oldLog(t, dir, id)
	g := newGate()
	s := labelScheduler(t, dir, g)
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() { defer close(done); s.Tick(ctx) }()
	<-g.started
	cancel()
	<-done
	if got, err := s.Store.Get(LabelName, id); err != nil || got != nil {
		t.Fatalf("canceled result: %+v %v", got, err)
	}
}
