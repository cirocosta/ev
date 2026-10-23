package routine

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func TestWorkflowActivationAndDeferredSources(t *testing.T) {
	now := time.Now()
	r, j, _, _ := newRuns(t, &now)
	job := Job{
		ID:      event.NewID(),
		Name:    "Archive",
		Prompt:  "Learn",
		Cwd:     t.TempDir(),
		Enabled: true,
		Trigger: Trigger{Kind: "archive"},
	}
	saved, err := j.Put(context.Background(), job, now)
	if err != nil {
		t.Fatal(err)
	}
	now = now.Add(time.Hour)
	saved.Prompt = "Changed"
	saved, err = j.Put(context.Background(), saved, now)
	if err != nil {
		t.Fatal(err)
	}
	if !saved.Activated.Equal(saved.Created) {
		t.Fatal("prompt edit reset activation")
	}
	sources := []event.WorkflowSource{
		{Kind: "archive", ID: "old", Version: "1", Time: saved.Created},
		{Kind: "archive", ID: "new", Version: "1", Time: now},
	}
	r.Sources = func(context.Context, Job) ([]event.WorkflowSource, error) { return sources, nil }
	seen := map[string]bool{}
	r.Seen = func(id string) bool { return seen[id] }
	targets, err := r.Targets(context.Background())
	if err != nil || len(targets) != 1 {
		t.Fatalf("targets %v: %v", targets, err)
	}
	target := targets[0]
	if !strings.Contains(target.Marker, "new") {
		t.Fatal("replayed old source")
	}
	r.Start = func(_ context.Context, j Job) (string, error) {
		if j.Source == nil || j.Source.ID != "new" {
			t.Fatal("source missing")
		}
		return j.RunID, nil
	}
	data, err := r.Run(context.Background(), target, nil)
	if err != nil {
		t.Fatal(err)
	}
	var run RunData
	_ = json.Unmarshal(data, &run)
	seen[run.Session] = true
	targets, _ = r.Targets(context.Background())
	if len(targets) != 0 {
		t.Fatal("source replayed")
	}
	r.Active = func(string) bool { return true }
	seen = map[string]bool{}
	targets, _ = r.Targets(context.Background())
	if len(targets) != 0 {
		t.Fatal("overlapping run")
	}
	if err := r.RunNow(job.ID); err == nil {
		t.Fatal("event run-now accepted")
	}
}

func TestOneShotAndStableFailedSlot(t *testing.T) {
	now := time.Now()
	r, j, store, _ := newRuns(t, &now)
	due := now.Add(time.Minute)
	job := Job{
		ID:       event.NewID(),
		Name:     "Once",
		Prompt:   "Do it",
		Cwd:      t.TempDir(),
		Enabled:  true,
		Schedule: Schedule{At: &due},
	}
	job, err := j.Put(context.Background(), job, now)
	if err != nil {
		t.Fatal(err)
	}
	now = due.Add(time.Second)
	targets, _ := r.Targets(context.Background())
	if len(targets) != 1 {
		t.Fatal(targets)
	}
	marker := targets[0].Marker
	_ = store.Put(
		context.Background(),
		Result{Routine: JobsName, Target: job.ID, Marker: marker, Time: now, Error: "failure"},
	)
	targets, _ = r.Targets(context.Background())
	if len(targets) != 1 || targets[0].Marker != marker {
		t.Fatal("retry lost stable slot")
	}
	_ = store.Put(
		context.Background(),
		Result{Routine: JobsName, Target: job.ID, Marker: marker, Time: now},
	)
	if _, ok := r.Next(job); ok {
		t.Fatal("one shot repeated")
	}
}

func TestGitHubAllPagesAndSelectedVersion(t *testing.T) {
	calls := 0
	updated := time.Now().UTC().Format(time.RFC3339)
	s := Sources{GitHub: func(_ context.Context, args ...string) ([]byte, error) {
		calls++
		if args[0] != "api" || args[2] != "github.com" || args[4] != "GET" {
			t.Fatal(args)
		}
		if calls == 2 {
			return []byte("[]"), nil
		}
		prs := make([]map[string]any, 100)
		for i := range prs {
			prs[i] = map[string]any{
				"number":     i + 1,
				"title":      "PR",
				"updated_at": updated,
				"head":       map[string]string{"sha": "abc", "ref": "main"},
			}
		}
		return json.Marshal(prs)
	}}
	out, err := s.Poll(
		context.Background(),
		Job{Trigger: Trigger{Kind: "github", Repository: "owner/repo"}},
	)
	if err != nil || len(out) != 100 || calls != 2 {
		t.Fatalf("%d %d %v", len(out), calls, err)
	}
	if _, err := s.github(context.Background(), "owner/repo;rm"); err == nil {
		t.Fatal("unsafe repo accepted")
	}
}

func TestJiraReadOnlyPaginationAndErrors(t *testing.T) {
	calls := 0
	srv := httptest.NewTLSServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls++
		if r.Method != "POST" || r.URL.Path != "/rest/api/3/search/jql" {
			t.Fatal(r.Method, r.URL)
		}
		email, token, ok := r.BasicAuth()
		if !ok || email != "email" || token != "secret" {
			t.Fatal("auth missing")
		}
		var body map[string]any
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Fatal(err)
		}
		if calls == 1 {
			_, _ = fmt.Fprint(
				w,
				`{"issues":[{"id":"1","key":"A-1","fields":{"summary":"One","updated":"2026-01-01T00:00:00.000+0000"}}],"nextPageToken":"next"}`,
			)
			return
		}
		if body["nextPageToken"] != "next" {
			t.Fatal(body)
		}
		_, _ = fmt.Fprint(w, `{"issues":[],"isLast":true}`)
	}))
	defer srv.Close()
	env := map[string]string{
		"JIRA_HOST":         srv.URL,
		"JIRA_EMAIL":        "email",
		"JIRA_ACCESS_TOKEN": "secret",
	}
	s := Sources{Client: srv.Client(), Getenv: func(k string) string { return env[k] }}
	out, err := s.Poll(
		context.Background(),
		Job{Trigger: Trigger{Kind: "jira", JQL: "project = A"}},
	)
	if err != nil || len(out) != 1 || calls != 2 {
		t.Fatalf("%v %v", out, err)
	}
	delete(env, "JIRA_ACCESS_TOKEN")
	_, err = s.jira(context.Background(), "x")
	if err == nil || !strings.Contains(err.Error(), "JIRA_ACCESS_TOKEN") {
		t.Fatal(err)
	}
	for _, host := range []string{"http://host", "https://user:secret@host", "https://host/path", "https://host?token=secret"} {
		if _, err := jiraHost(host); err == nil {
			t.Errorf("accepted %s", host)
		}
	}
}

func TestPollingErrorsVisible(t *testing.T) {
	now := time.Now()
	r, j, store, _ := newRuns(t, &now)
	job := Job{
		ID:      event.NewID(),
		Name:    "Jira",
		Prompt:  "Inspect",
		Cwd:     t.TempDir(),
		Enabled: true,
		Trigger: Trigger{Kind: "jira", JQL: "project = A"},
	}
	if _, err := j.Put(context.Background(), job, now); err != nil {
		t.Fatal(err)
	}
	r.Sources = func(context.Context, Job) ([]event.WorkflowSource, error) {
		return nil, errors.New("configure credentials")
	}
	_, _ = r.Targets(context.Background())
	last, err := store.Get(JobsName, job.ID)
	if err != nil || last == nil || last.Error != "configure credentials" {
		t.Fatalf("%+v %v", last, err)
	}
}

func TestJiraRejectsRedirectsAndRepeatedTokens(t *testing.T) {
	for _, redirect := range []bool{false, true} {
		t.Run(fmt.Sprint(redirect), func(t *testing.T) {
			calls := 0
			srv := httptest.NewTLSServer(
				http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
					calls++
					if redirect {
						http.Redirect(w, r, "https://other.invalid/secret", http.StatusFound)
						return
					}
					_, _ = fmt.Fprint(w, `{"issues":[],"nextPageToken":"repeat"}`)
				}),
			)
			defer srv.Close()
			s := Sources{Client: srv.Client(), Getenv: func(key string) string {
				if key == "JIRA_HOST" {
					return srv.URL
				}
				return "secret"
			}}
			_, err := s.Poll(context.Background(), Job{Trigger: Trigger{Kind: "jira", JQL: "x"}})
			if err == nil || strings.Contains(err.Error(), "secret") {
				t.Fatalf("unsafe error %v", err)
			}
			if redirect && calls != 1 {
				t.Fatal("followed redirect")
			}
			if !redirect && calls != 2 {
				t.Fatal("did not reject repeated token")
			}
		})
	}
}

func TestGitHubObservedTransitionsSurviveRestart(t *testing.T) {
	now := time.Now()
	r, jobs, store, _ := newRuns(t, &now)
	job, err := jobs.Put(
		t.Context(),
		Job{
			ID:      event.NewID(),
			Name:    "PR",
			Prompt:  "review",
			Cwd:     t.TempDir(),
			Enabled: true,
			Trigger: Trigger{Kind: "github", Repository: "o/r"},
		},
		now,
	)
	if err != nil {
		t.Fatal(err)
	}
	source := event.WorkflowSource{
		Kind:    "github",
		ID:      "o/r#1",
		Version: "A",
		Time:    now.Add(-time.Hour),
	}
	seen := map[string]bool{}
	poll := func(want int) []Target {
		t.Helper()
		r.Sources = func(context.Context, Job) ([]event.WorkflowSource, error) { return []event.WorkflowSource{source}, nil }
		r.Seen = func(id string) bool { return seen[id] }
		targets, err := r.Targets(t.Context())
		if err != nil || len(targets) != want {
			t.Fatalf("targets=%v err=%v want=%d", targets, err, want)
		}
		return targets
	}
	poll(0)              // first observation establishes an old PR baseline.
	source.Version = "B" // base SHA can change without updated_at changing.
	first := poll(1)[0]
	r = &Runs{Jobs: jobs, Store: NewStore(store.dir), Now: func() time.Time { return now }}
	if retry := poll(1)[0]; retry.Marker != first.Marker {
		t.Fatal("pending observation changed identity on restart")
	}
	seen[ExecutionID(job.ID, first.Marker)] = true
	r = &Runs{Jobs: jobs, Store: NewStore(store.dir), Now: func() time.Time { return now }}
	poll(0)
	source.Version = "A"
	source.Time = now.Add(time.Minute)
	second := poll(1)[0]
	if first.Marker == second.Marker {
		t.Fatal("reversion reused execution identity")
	}
	seen[ExecutionID(job.ID, second.Marker)] = true
	source.Time = now.Add(2 * time.Minute)
	poll(0) // timestamp-only updates do not dispatch.
	source.Version = "B"
	third := poll(1)[0]
	if third.Marker == first.Marker {
		t.Fatal("historical selected digest suppressed observed reversion")
	}
}

type workflowFailureFixture map[string]error

func (e workflowFailureFixture) Error() string                      { return "recovery failed" }
func (e workflowFailureFixture) WorkflowFailures() map[string]error { return e }

func TestWorkflowRecoveryFailureDoesNotBlockOtherTargets(t *testing.T) {
	now := time.Now()
	r, jobs, store, _ := newRuns(t, &now)
	bad, good := event.NewID(), event.NewID()
	for _, id := range []string{bad, good} {
		if _, err := jobs.Put(
			t.Context(),
			Job{
				ID:       id,
				Name:     "recover",
				Prompt:   "work",
				Cwd:      t.TempDir(),
				Enabled:  true,
				Schedule: Schedule{Every: "5m"},
			},
			now,
		); err != nil {
			t.Fatal(err)
		}
	}
	now = now.Add(time.Hour)
	r.Recover = func(context.Context) error {
		return workflowFailureFixture{bad: errors.New("restore the missing run directory")}
	}
	targets, err := r.Targets(t.Context())
	if err != nil || len(targets) != 1 || targets[0].ID != good {
		t.Fatalf("targets=%v error=%v", targets, err)
	}
	result, err := store.Get(JobsName, bad)
	if err != nil || result == nil || result.Error == "" {
		t.Fatalf("missing visible recovery error: %v %v", result, err)
	}
	version := store.Version()
	if _, err := r.Targets(t.Context()); err != nil {
		t.Fatal(err)
	}
	if store.Version() != version {
		t.Fatal("repeated recovery error rewrote result")
	}
}

func TestGitHubQueuesObservedReversionBeforeDispatch(t *testing.T) {
	now := time.Now()
	r, jobs, store, _ := newRuns(t, &now)
	job, err := jobs.Put(
		t.Context(),
		Job{
			ID:      event.NewID(),
			Name:    "PR",
			Prompt:  "review",
			Cwd:     t.TempDir(),
			Enabled: true,
			Trigger: Trigger{Kind: "github", Repository: "o/r"},
		},
		now,
	)
	if err != nil {
		t.Fatal(err)
	}
	source := event.WorkflowSource{
		Kind:    "github",
		ID:      "o/r#1",
		Version: "A",
		Time:    now.Add(time.Minute),
	}
	r.Sources = func(context.Context, Job) ([]event.WorkflowSource, error) { return []event.WorkflowSource{source}, nil }
	seen := map[string]bool{}
	r.Seen = func(id string) bool { return seen[id] }
	first, _ := r.Targets(t.Context())
	source.Version = "B"
	_, _ = r.Targets(t.Context())
	source.Version = "A"
	_, _ = r.Targets(t.Context())
	r.Store = NewStore(store.dir)
	seen[ExecutionID(job.ID, first[0].Marker)] = true
	second, err := r.Targets(t.Context())
	if err != nil || len(second) != 1 {
		t.Fatalf("B missing: %v %v", second, err)
	}
	seen[ExecutionID(job.ID, second[0].Marker)] = true
	third, err := r.Targets(t.Context())
	if err != nil || len(third) != 1 || third[0].Marker == first[0].Marker {
		t.Fatalf("observed reversion lost: %v %v", third, err)
	}
}

func TestGitHubTimestampedReversion(t *testing.T) {
	now := time.Now()
	r, jobs, _, _ := newRuns(t, &now)
	job, err := jobs.Put(
		t.Context(),
		Job{
			ID:      event.NewID(),
			Name:    "PR",
			Prompt:  "review",
			Cwd:     t.TempDir(),
			Enabled: true,
			Trigger: Trigger{Kind: "github", Repository: "o/r"},
		},
		now,
	)
	if err != nil {
		t.Fatal(err)
	}
	source := event.WorkflowSource{Kind: "github", ID: "o/r#1"}
	r.Sources = func(context.Context, Job) ([]event.WorkflowSource, error) { return []event.WorkflowSource{source}, nil }
	seen := map[string]bool{}
	r.Seen = func(id string) bool { return seen[id] }
	for _, digest := range []string{"A", "B", "A"} {
		source.Version = digest
		now = now.Add(time.Minute)
		source.Time = now
		targets, err := r.Targets(t.Context())
		if err != nil || len(targets) != 1 {
			t.Fatalf("digest %s: targets=%v error=%v", digest, targets, err)
		}
		seen[ExecutionID(job.ID, targets[0].Marker)] = true
	}
}

func TestGitHubObservationBackpressure(t *testing.T) {
	for _, summary := range []string{"small", strings.Repeat("x", 16<<10)} {
		t.Run(fmt.Sprint(len(summary)), func(t *testing.T) {
			now := time.Now()
			r, jobs, store, _ := newRuns(t, &now)
			job, err := jobs.Put(
				t.Context(),
				Job{
					ID:      event.NewID(),
					Name:    "review",
					Prompt:  "review",
					Cwd:     t.TempDir(),
					Enabled: true,
					Trigger: Trigger{Kind: "github", Repository: "o/r"},
				},
				now,
			)
			if err != nil {
				t.Fatal(err)
			}
			startupErr := errors.New("startup withheld")
			r.Start = func(context.Context, Job) (string, error) { return "", startupErr }
			source := event.WorkflowSource{
				Kind:    "github",
				ID:      "o/r#1",
				Time:    now.Add(time.Second),
				Summary: summary,
			}
			var before sourceIndex
			overflow := false
			for i := 0; i < 200; i++ {
				source.Version = fmt.Sprint(i % 2)
				pending, err := r.githubObservations(
					t.Context(),
					job,
					[]event.WorkflowSource{source},
				)
				if err != nil {
					overflow = true
					after, readErr := r.readSourceIndex(job)
					if readErr != nil {
						t.Fatal(readErr)
					}
					if !reflect.DeepEqual(before, after) {
						t.Fatal("overflow changed committed cursor or pending")
					}
					if len(pending) == 0 {
						t.Fatal("backpressure prevents draining")
					}
					info, statErr := os.Stat(store.path("workflow-sources", job.ID))
					if statErr != nil || info.Size() > maxSourceFileBytes {
						t.Fatalf("storage bound: %v %v", info, statErr)
					}
					if len(summary) == 5 &&
						len(after.Entities[source.ID].Pending) != maxSourcePending {
						t.Fatal("count limit not reached")
					}
					r.Sources = func(context.Context, Job) ([]event.WorkflowSource, error) { return []event.WorkflowSource{source}, nil }
					if targets := r.sourceTargets(t.Context(), job); len(targets) != 1 {
						t.Fatal("backpressure withheld pending dispatch")
					}
					result, getErr := store.Get(JobsName, job.ID)
					if getErr != nil || result == nil ||
						!strings.Contains(result.Error, "queue is full") {
						t.Fatalf("missing visible error: %v %v", result, getErr)
					}
					break
				}
				targets := r.nextSourceTarget(job, pending)
				if len(targets) != 1 {
					t.Fatal("missing retry while startup fails")
				}
				if _, err := r.Run(t.Context(), targets[0], nil); !errors.Is(err, startupErr) {
					t.Fatalf("startup: %v", err)
				}
				before, err = r.readSourceIndex(job)
				if err != nil {
					t.Fatal(err)
				}
			}
			if !overflow {
				t.Fatal("unbounded observation queue")
			}
			r = &Runs{
				Store: NewStore(store.dir),
				Now:   func() time.Time { return now },
				Seen:  func(string) bool { return true },
			}
			if _, err := r.githubObservations(
				t.Context(),
				job,
				[]event.WorkflowSource{source},
			); err != nil {
				t.Fatal(err)
			}
			after, err := r.readSourceIndex(job)
			if err != nil {
				t.Fatal(err)
			}
			if len(after.Entities[source.ID].Pending) != 1 {
				t.Fatal("did not resume observation after draining")
			}
		})
	}
}

func TestGitHubRejectsOversizedSourceIndexBeforeDecode(t *testing.T) {
	now := time.Now()
	r, _, store, _ := newRuns(t, &now)
	job := Job{ID: event.NewID(), Activated: now}
	path := store.path("workflow-sources", job.ID)
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	file, err := os.Create(path)
	if err != nil {
		t.Fatal(err)
	}
	if err := file.Truncate(maxSourceFileBytes + 1); err != nil {
		t.Fatal(err)
	}
	if err := file.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := r.readSourceIndex(job); !errors.Is(err, errSourceBackpressure) {
		t.Fatalf("oversized read: %v", err)
	}
	if len(store.results) != 0 {
		t.Fatal("oversized index cached")
	}
}
