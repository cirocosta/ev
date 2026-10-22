package routine

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// fake counts its runs and returns data or an error.
type fake struct {
	targets []Target
	runs    []string
	err     error
}

func (f *fake) Name() string { return "fake" }

func (f *fake) Targets(context.Context) ([]Target, error) { return f.targets, nil }

func (f *fake) Run(_ context.Context, t Target, _ *Result) (json.RawMessage, error) {
	f.runs = append(f.runs, t.ID)
	if f.err != nil {
		return nil, f.err
	}
	return json.RawMessage(`"` + t.Marker + `"`), nil
}

type clock struct{ now time.Time }

func (c *clock) Now() time.Time { return c.now }

func scheduler(t *testing.T, r Routine, c *clock) *Scheduler {
	t.Helper()
	return &Scheduler{
		Routines: []Routine{r},
		Store:    NewStore(t.TempDir()),
		Wait:     2 * time.Minute,
		Retry:    30 * time.Minute,
		Budget:   3,
		Now:      c.Now,
	}
}

func TestATargetRunsAgainOnlyAfterItChanges(t *testing.T) {
	ctx := context.Background()
	c := &clock{now: time.Unix(1000, 0)}
	f := &fake{targets: []Target{{ID: "a", Marker: "1"}}}
	s := scheduler(t, f, c)

	s.Tick(ctx)
	s.Tick(ctx)
	if len(f.runs) != 1 {
		t.Fatalf("an unchanged target ran %d times", len(f.runs))
	}
	f.targets[0].Marker = "2"
	s.Tick(ctx)
	if len(f.runs) != 1 {
		t.Fatal("a changed target ran again before the wait")
	}
	c.now = c.now.Add(3 * time.Minute)
	s.Tick(ctx)
	if len(f.runs) != 2 {
		t.Fatalf("a changed target after the wait: %d runs", len(f.runs))
	}
	got, err := s.Store.Get("fake", "a")
	if err != nil || string(got.Data) != `"2"` || got.Marker != "2" {
		t.Fatalf("stored %+v, %v", got, err)
	}
}

func TestAFailedRunKeepsTheLastDataAndRetriesLater(t *testing.T) {
	ctx := context.Background()
	c := &clock{now: time.Unix(1000, 0)}
	f := &fake{targets: []Target{{ID: "a", Marker: "1"}}}
	s := scheduler(t, f, c)
	s.Tick(ctx)

	f.err = errors.New("model down")
	f.targets[0].Marker = "2"
	c.now = c.now.Add(3 * time.Minute)
	s.Tick(ctx)
	got, _ := s.Store.Get("fake", "a")
	if got.Error != "model down" || string(got.Data) != `"1"` {
		t.Fatalf("after a failure: %+v", got)
	}
	s.Tick(ctx)
	if len(f.runs) != 2 {
		t.Fatal("a failed run was retried at once")
	}
	c.now = c.now.Add(31 * time.Minute)
	f.err = nil
	s.Tick(ctx)
	if got, _ := s.Store.Get("fake", "a"); len(f.runs) != 3 || got.Error != "" {
		t.Fatalf("retry: %d runs, %+v", len(f.runs), got)
	}
}

func TestTheBudgetLimitsRunsPerHour(t *testing.T) {
	ctx := context.Background()
	c := &clock{now: time.Unix(1000, 0)}
	f := &fake{}
	for _, id := range []string{"a", "b", "c", "d", "e"} {
		f.targets = append(f.targets, Target{ID: id, Marker: "1"})
	}
	s := scheduler(t, f, c)
	s.Tick(ctx)
	if len(f.runs) != 3 {
		t.Fatalf("%d runs within a budget of 3", len(f.runs))
	}
	c.now = c.now.Add(61 * time.Minute)
	s.Tick(ctx)
	if len(f.runs) != 5 {
		t.Fatalf("after an hour: %d runs", len(f.runs))
	}
}

// model replies with a fixed text and keeps the last request.
type model struct {
	reply   string
	request llm.Request
}

func (m *model) Model() string { return "fake" }

func (m *model) Complete(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
	m.request = r
	return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: m.reply}}, nil
}

// TestStoreRemembers reads a result once, absent results included, and
// sees each Put; a new store reads what the last one wrote.
func TestStoreRemembers(t *testing.T) {
	dir := t.TempDir()
	s := NewStore(dir)
	if got, err := s.Get("fake", "a"); got != nil || err != nil {
		t.Fatalf("absent: %+v, %v", got, err)
	}
	put := func(marker string) {
		t.Helper()
		if err := s.Put(
			context.Background(),
			Result{Routine: "fake", Target: "a", Marker: marker},
		); err != nil {
			t.Fatal(err)
		}
	}
	put("1")
	if got, _ := s.Get("fake", "a"); got == nil || got.Marker != "1" {
		t.Fatalf("after a put: %+v", got)
	}
	put("2")
	if err := os.Remove(filepath.Join(dir, "fake", "a.json")); err != nil {
		t.Fatal(err)
	}
	if got, _ := s.Get("fake", "a"); got == nil || got.Marker != "2" {
		t.Fatalf("not from memory: %+v", got)
	}
	put("3")
	if got, _ := NewStore(dir).Get("fake", "a"); got == nil || got.Marker != "3" {
		t.Fatalf("from disk: %+v", got)
	}
}
