package routine

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

const freshReply = `{"title":"Fresh","summary":"Updated","description":"Goal","state":"done","next":""}`

// oldLog writes a session log last changed a year ago, which the
// scheduled label routine no longer looks at.
func oldLog(t *testing.T, dir, id string) []byte {
	t.Helper()
	path := filepath.Join(dir, id+".jsonl")
	log := []byte(`{"type":"message","message":{"role":"user","text":"fix bug"}}` + "\n")
	if err := os.WriteFile(path, log, 0o600); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-365 * 24 * time.Hour)
	if err := os.Chtimes(path, old, old); err != nil {
		t.Fatal(err)
	}
	return log
}

// gate is a model that counts its calls and answers once released.
type gate struct {
	calls   atomic.Int32
	started chan struct{}
	release chan struct{}
}

func newGate() *gate {
	return &gate{started: make(chan struct{}, 16), release: make(chan struct{})}
}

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
	label := &Label{
		Dir:      dir,
		Since:    time.Hour,
		Provider: func() (llm.Provider, error) { return provider, nil },
	}
	return &Scheduler{Routines: []Routine{label}, Store: NewStore(t.TempDir()), Budget: 10}
}

func TestRefreshOldUnchangedLabel(t *testing.T) {
	dir := t.TempDir()
	id := strings.Repeat("a", 32)
	oldLog(t, dir, id)
	providerError := errors.New("provider unavailable")
	label := &Label{
		Dir:      dir,
		Since:    time.Hour,
		Provider: func() (llm.Provider, error) { return nil, providerError },
	}
	s := &Scheduler{Routines: []Routine{label}, Store: NewStore(t.TempDir())}
	previous := Result{
		Routine: LabelName,
		Target:  id,
		Marker:  "same",
		Data:    []byte(`{"title":"old"}`),
	}
	if err := s.Store.Put(context.Background(), previous); err != nil {
		t.Fatal(err)
	}
	targets, err := label.Targets(context.Background())
	if err != nil || len(targets) != 0 {
		t.Fatalf("targets %v: %v", targets, err)
	}
	calls := 0
	s.Done = func(Result) { calls++ }
	// a failure is no fresh label: each refresh tries again.
	for range 2 {
		if _, err := s.RefreshLabel(context.Background(), id); !errors.Is(err, providerError) {
			t.Fatalf("refresh: %v", err)
		}
	}
	got, err := s.Store.Get(LabelName, id)
	if err != nil || string(got.Data) != string(previous.Data) ||
		got.Error != providerError.Error() ||
		calls != 2 {
		t.Fatalf("result %+v, err %v, done %d", got, err, calls)
	}
}

func TestRefreshOfAFreshLabelCostsNoModelCall(t *testing.T) {
	dir := t.TempDir()
	id := strings.Repeat("b", 32)
	log := oldLog(t, dir, id)
	m := &model{reply: freshReply}
	calls := 0
	provider := func() (llm.Provider, error) { calls++; return m, nil }
	now := time.Now()
	s := &Scheduler{
		Routines: []Routine{&Label{Dir: dir, Since: time.Hour, Provider: provider}},
		Store:    NewStore(t.TempDir()),
		Now:      func() time.Time { return now },
	}
	for range 3 {
		got, err := s.RefreshLabel(context.Background(), id)
		if err != nil || got.Title != "Fresh" || got.Summary != "Updated" {
			t.Fatalf("label %+v: %v", got, err)
		}
	}
	if calls != 1 {
		t.Fatalf("%d model calls within the cooldown", calls)
	}
	now = now.Add(refreshCooldown)
	if _, err := s.RefreshLabel(context.Background(), id); err != nil || calls != 2 {
		t.Fatalf("after the cooldown: %d calls: %v", calls, err)
	}
	contents, err := os.ReadFile(filepath.Join(dir, id+".jsonl"))
	if err != nil || string(contents) != string(log) {
		t.Fatalf("log changed: %s, %v", contents, err)
	}
}

func TestRefreshesOfOneSessionShareOneModelCall(t *testing.T) {
	dir := t.TempDir()
	id := strings.Repeat("d", 32)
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
	// the first caller leaving stops neither the others nor the run.
	leave()
	close(g.release)
	wg.Wait()
	if g.calls.Load() != 1 || errs[1] != nil || errs[2] != nil {
		t.Fatalf("%d calls, errors %v", g.calls.Load(), errs)
	}
	got, err := s.Store.Get(LabelName, id)
	if err != nil || got == nil || got.Error != "" {
		t.Fatalf("stored %+v: %v", got, err)
	}
}

func TestRefreshWaitsForAScheduledRun(t *testing.T) {
	dir := t.TempDir()
	scheduled, asked := strings.Repeat("c", 32), strings.Repeat("e", 32)
	if err := os.WriteFile(
		filepath.Join(dir, scheduled+".jsonl"),
		[]byte(`{"type":"message","message":{"role":"user","text":"work"}}`+"\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	oldLog(t, dir, asked)
	g := newGate()
	s := labelScheduler(t, dir, g)
	ticked := make(chan struct{})
	go func() {
		defer close(ticked)
		s.Tick(context.Background())
	}()
	<-g.started
	short, cancel := context.WithTimeout(context.Background(), 20*time.Millisecond)
	defer cancel()
	if _, err := s.RefreshLabel(short, asked); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("refresh during a run: %v", err)
	}
	if g.calls.Load() != 1 {
		t.Fatalf("%d model calls at once", g.calls.Load())
	}
	// the refresh asked for still runs once the scheduled run ends.
	close(g.release)
	<-ticked
	if _, err := s.RefreshLabel(context.Background(), asked); err != nil {
		t.Fatal(err)
	}
	if g.calls.Load() != 2 {
		t.Fatalf("%d model calls, want 2", g.calls.Load())
	}
}

func TestCanceledRunKeepsTheLastResult(t *testing.T) {
	dir := t.TempDir()
	id := strings.Repeat("f", 32)
	if err := os.WriteFile(
		filepath.Join(dir, id+".jsonl"),
		[]byte(`{"type":"message","message":{"role":"user","text":"work"}}`+"\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	g := newGate()
	s := labelScheduler(t, dir, g)
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() {
		defer close(done)
		s.Tick(ctx)
	}()
	<-g.started
	cancel()
	<-done
	got, err := s.Store.Get(LabelName, id)
	if err != nil || got != nil {
		t.Fatalf("canceled result: %+v, %v", got, err)
	}
}
