package routine

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

func TestRefreshOldUnchangedLabel(t *testing.T) {
	dir := t.TempDir()
	id := strings.Repeat("a", 32)
	path := filepath.Join(dir, id+".jsonl")
	if err := os.WriteFile(
		path,
		[]byte(`{"type":"message","message":{"role":"user","text":"fix bug"}}`+"\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-365 * 24 * time.Hour)
	if err := os.Chtimes(path, old, old); err != nil {
		t.Fatal(err)
	}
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
	s.execution.Lock()
	if _, err := s.RefreshLabel(context.Background(), id); !errors.Is(err, ErrBusy) {
		t.Fatalf("busy: %v", err)
	}
	s.execution.Unlock()
}

func TestRefreshSuccessBypassesMarkerAndPreservesLog(t *testing.T) {
	dir := t.TempDir()
	id := strings.Repeat("b", 32)
	path := filepath.Join(dir, id+".jsonl")
	log := []byte(`{"type":"message","message":{"role":"user","text":"fix bug"}}` + "\n")
	if err := os.WriteFile(path, log, 0o600); err != nil {
		t.Fatal(err)
	}
	old := time.Now().Add(-365 * 24 * time.Hour)
	if err := os.Chtimes(path, old, old); err != nil {
		t.Fatal(err)
	}
	m := &model{
		reply: `{"title":"Fresh","summary":"Updated","description":"Goal","state":"done","next":""}`,
	}
	label := &Label{
		Dir:      dir,
		Since:    time.Hour,
		Provider: func() (llm.Provider, error) { return m, nil },
	}
	s := &Scheduler{Routines: []Routine{label}, Store: NewStore(t.TempDir())}
	for range 2 {
		got, err := s.RefreshLabel(context.Background(), id)
		if err != nil || got.Title != "Fresh" || got.Summary != "Updated" {
			t.Fatalf("label %+v: %v", got, err)
		}
	}
	before, _ := s.Store.Get(LabelName, id)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := s.RefreshLabel(ctx, id); !errors.Is(err, context.Canceled) {
		t.Fatalf("canceled: %v", err)
	}
	after, _ := s.Store.Get(LabelName, id)
	if before != after {
		t.Fatal("cancellation changed result")
	}
	contents, err := os.ReadFile(path)
	if err != nil || string(contents) != string(log) {
		t.Fatalf("log changed: %s, %v", contents, err)
	}
}

type blockingLabelModel struct{ started chan struct{} }

func (*blockingLabelModel) Model() string { return "blocked" }

func (m *blockingLabelModel) Complete(
	ctx context.Context,
	_ llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	close(m.started)
	<-ctx.Done()
	return llm.Response{}, ctx.Err()
}

func TestScheduledLabelExcludesRefreshAndCancels(t *testing.T) {
	for _, manual := range []bool{false, true} {
		t.Run(fmt.Sprint("manual=", manual), func(t *testing.T) {
			testLabelExclusion(t, manual)
		})
	}
}

func testLabelExclusion(t *testing.T, manual bool) {
	t.Helper()
	dir := t.TempDir()
	id := strings.Repeat("c", 32)
	if err := os.WriteFile(
		filepath.Join(dir, id+".jsonl"),
		[]byte(`{"type":"message","message":{"role":"user","text":"work"}}`+"\n"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	m := &blockingLabelModel{started: make(chan struct{})}
	label := &Label{
		Dir:      dir,
		Since:    time.Hour,
		Provider: func() (llm.Provider, error) { return m, nil },
	}
	s := &Scheduler{Routines: []Routine{label}, Store: NewStore(t.TempDir()), Budget: 10}
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	done := make(chan struct{})
	go func() {
		defer close(done)
		if manual {
			_, _ = s.RefreshLabel(ctx, id)
		} else {
			s.Tick(ctx)
		}
	}()
	<-m.started
	// a tick during either kind of run must not start another provider call.
	s.Tick(context.Background())
	if _, err := s.RefreshLabel(context.Background(), id); !errors.Is(err, ErrBusy) {
		t.Fatalf("busy: %v", err)
	}
	cancel()
	<-done
	got, err := s.Store.Get(LabelName, id)
	if err != nil || got != nil {
		t.Fatalf("canceled result: %+v, %v", got, err)
	}
}
