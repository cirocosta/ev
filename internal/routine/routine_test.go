package routine

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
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

func TestParseLabel(t *testing.T) {
	got, err := ParseLabel("Sure:\n```json\n" +
		`{"title":"Fix flaky race test.","summary":"Found the race.","state":"done","next":""}` +
		"\n```")
	if err != nil {
		t.Fatal(err)
	}
	want := event.Label{Title: "Fix flaky race test", Summary: "Found the race.", State: "done"}
	if got != want {
		t.Fatalf("got %+v", got)
	}
	for _, bad := range []string{
		"no json",
		`{"title":"x","summary":"y","state":"maybe"}`,
		`{"title":" ","summary":"y","state":"done"}`,
	} {
		if _, err := ParseLabel(bad); err == nil {
			t.Errorf("%q: no error", bad)
		}
	}
}

func TestDigestKeepsTheFirstPromptAndTheEnd(t *testing.T) {
	events := []event.Event{
		{Session: &event.Session{ID: "s", Cwd: "/w/ev"}},
		{TurnStart: &event.TurnStart{ID: "t1"}},
		{
			Message: &event.Message{
				Message: llm.Message{Role: llm.User, Text: "fix the  tests\nplease"},
			},
		},
	}
	for range 200 {
		events = append(events, event.Event{Message: &event.Message{Message: llm.Message{
			Role: llm.Assistant,
			Text: strings.Repeat("x", 100),
			ToolCalls: []llm.ToolCall{
				{Name: "shell", Arguments: json.RawMessage(`{"command":"go test"}`)},
			},
		}}})
	}
	events = append(
		events,
		event.Event{TurnEnd: &event.TurnEnd{ID: "t1", Status: "failed", Error: "boom"}},
	)
	digest := Digest(events)
	if len(digest) > digestBytes {
		t.Fatalf("digest of %d bytes", len(digest))
	}
	for _, want := range []string{"directory: /w/ev", "person: fix the tests please", "\n...\n", "turn ended: failed (boom)"} {
		if !strings.Contains(digest, want) {
			t.Errorf("digest lacks %q", want)
		}
	}
	if strings.Contains(digest, "a turn is running now") {
		t.Error("an ended turn is said to run")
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

func TestLabelReadsALogAndAsksTheModel(t *testing.T) {
	dir := t.TempDir()
	id := event.NewID()
	log := strings.Join([]string{
		`{"seq":1,"type":"session","session":{"id":"` + id + `","cwd":"/w/ev"}}`,
		`{"seq":2,"type":"turn.start","turn_start":{"id":"t1"}}`,
		`{"seq":3,"type":"message","message":{"role":"user","text":"add a disk report"}}`,
		`{"seq":4,"type":"meta","meta":{"title":"Mine","client":"view"}}`,
	}, "\n") + "\n"
	if err := os.WriteFile(filepath.Join(dir, id+".jsonl"), []byte(log), 0o600); err != nil {
		t.Fatal(err)
	}
	m := &model{
		reply: `{"title":"Add a disk report","description":" Report disk use. ",` +
			`"summary":"Started.","state":"working","next":"write it"}`,
	}
	l := &Label{
		Dir:      dir,
		Provider: func() (llm.Provider, error) { return m, nil },
		Since:    time.Hour,
	}
	targets, err := l.Targets(context.Background())
	if err != nil || len(targets) != 1 || targets[0].ID != id {
		t.Fatalf("targets %+v, %v", targets, err)
	}
	data, err := l.Run(
		context.Background(),
		targets[0],
		&Result{Data: json.RawMessage(`{"title":"old"}`)},
	)
	if err != nil {
		t.Fatal(err)
	}
	var label event.Label
	if err := json.Unmarshal(data, &label); err != nil || label.State != event.LabelWorking ||
		label.Title != "Add a disk report" || label.Description != "Report disk use." {
		t.Fatalf("label %s, %v", data, err)
	}
	// the routine keeps its own title apart and never writes to the log,
	// where a person's title lives.
	if after, err := os.ReadFile(filepath.Join(dir, id+".jsonl")); err != nil ||
		string(after) != log {
		t.Fatalf("the log changed: %s, %v", after, err)
	}
	prompt := m.request.Messages[0].Text
	for _, want := range []string{"person: add a disk report", "a turn is running now", `{"title":"old"}`} {
		if !strings.Contains(prompt, want) {
			t.Errorf("prompt lacks %q:\n%s", want, prompt)
		}
	}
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
