package server

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/notify"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

// script is a provider that plays its responses in order.
type script struct {
	mu        sync.Mutex
	responses []llm.Message
}

func (s *script) Model() string { return "script" }

func (s *script) Complete(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	next := llm.Message{Role: llm.Assistant, Text: "done"}
	if len(s.responses) > 0 {
		next, s.responses = s.responses[0], s.responses[1:]
	}
	return llm.Response{Message: next}, nil
}

// notifying is a server whose sessions follow a script and whose
// notifications follow its sessions.
func notifying(t *testing.T, responses ...llm.Message) (http.Handler, *notify.Center, string) {
	t.Helper()
	center, err := notify.New(filepath.Join(t.TempDir(), "notifications.json"))
	if err != nil {
		t.Fatal(err)
	}
	provider := &script{responses: responses}
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(t.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: provider, Window: 100000}, nil
		},
		Changed: func(id, _ string) { center.Changed(id) },
	})
	if err != nil {
		t.Fatal(err)
	}
	center.Sessions = manager
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() { center.Run(ctx); close(done) }()
	t.Cleanup(func() {
		cancel()
		<-done
		_ = manager.Shutdown()
	})
	dir := t.TempDir()
	h := Handler(Config{
		Sessions:      manager,
		Defaults:      event.Settings{Model: "script", Permissions: event.Ask},
		Dir:           dir,
		Notifications: center,
	}, true, "")
	return h, center, dir
}

// awaitNotification waits until the center holds a notification that
// satisfies ok.
func awaitNotification(
	t *testing.T,
	c *notify.Center,
	ok func(*notify.Notification) bool,
) *notify.Notification {
	t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		for _, n := range c.List().Notifications {
			if ok(n) {
				return n
			}
		}
		time.Sleep(5 * time.Millisecond)
	}
	t.Fatalf("no such notification in %+v", c.List())
	return nil
}

// TestANotificationApprovesItsSession follows a session that waits for
// an approval: a notification appears with the actions that answer it,
// the stream delivers it, and approving from it lets the turn finish.
func TestANotificationApprovesItsSession(t *testing.T) {
	h, center, _ := notifying(t, llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
		ID: "c1", Name: "write_file", Arguments: json.RawMessage(`{"path":"a.txt","content":"x"}`),
	}}})
	web := httptest.NewServer(h)
	t.Cleanup(web.Close)
	stream := openStream(t, web.URL)

	id := strings.Repeat("e", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	input := event.Input{ID: event.NewID(), Text: "write a.txt", Mode: event.Queue}
	if w := post(t, h, "/v1/sessions/"+id+"/input", input); w.Code != http.StatusOK {
		t.Fatalf("input = %d %s", w.Code, w.Body)
	}
	n := awaitNotification(t, center, func(n *notify.Notification) bool {
		return n.Kind == notify.KindApproval
	})
	if n.ID != notify.SessionSlot(id) || n.Target.Session != id || len(n.Actions) != 2 {
		t.Fatalf("approval: %+v", n)
	}
	if f := stream.next(t, notify.FrameUpsert); f.Notification.Kind != notify.KindApproval {
		t.Errorf("streamed: %+v", f)
	}

	w := post(t, h, "/v1/notifications/act", ActRequest{ID: n.ID, Action: "nope"})
	if w.Code != http.StatusBadRequest {
		t.Errorf("an unknown action = %d", w.Code)
	}
	if w := post(
		t,
		h,
		"/v1/notifications/act",
		ActRequest{ID: n.ID, Action: "approve"},
	); w.Code != http.StatusOK {
		t.Fatalf("approve = %d %s", w.Code, w.Body)
	}
	// the turn ends with nobody watching: the slot says it finished.
	awaitNotification(t, center, func(n *notify.Notification) bool {
		return n.Kind == notify.KindFinished && n.Target.Session == id
	})
	r := httptest.NewRequest(http.MethodGet, "/v1/notifications", nil)
	r.Header.Set(HeaderClient, "test")
	rec := httptest.NewRecorder()
	h.ServeHTTP(rec, r)
	var list notify.List
	if err := json.NewDecoder(rec.Body).Decode(&list); err != nil || len(list.Notifications) != 1 {
		t.Fatalf("list: %+v, %v", list, err)
	}
	if w := post(t, h, "/v1/notifications/read", ReadRequest{All: true}); w.Code != http.StatusOK {
		t.Fatalf("read = %d", w.Code)
	}
	if got, _ := center.Get(n.ID); !got.Read {
		t.Error("read all left it unread")
	}
	if w := post(
		t,
		h,
		"/v1/notifications/dismiss",
		DismissRequest{ID: n.ID},
	); w.Code != http.StatusOK {
		t.Fatalf("dismiss = %d", w.Code)
	}
	if w := post(
		t,
		h,
		"/v1/notifications/dismiss",
		DismissRequest{ID: n.ID},
	); w.Code != http.StatusNotFound {
		t.Errorf("dismiss twice = %d", w.Code)
	}
}

// TestActingTakesControlOnlyWhenAsked refuses to answer for a session
// that another client controls, unless the request claims it.
func TestActingTakesControlOnlyWhenAsked(t *testing.T) {
	h, center, _ := notifying(t, llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{
		ID: "c1", Name: "write_file", Arguments: json.RawMessage(`{"path":"a.txt","content":"x"}`),
	}}})
	id := strings.Repeat("f", 32)
	post(t, h, "/v1/sessions", CreateRequest{ID: id})
	input := event.Input{ID: event.NewID(), Text: "write", Mode: event.Queue}
	r := httptest.NewRequest(http.MethodPost, "/v1/sessions/"+id+"/input", jsonBody(t, input))
	r.Header.Set(HeaderClient, "terminal")
	h.ServeHTTP(httptest.NewRecorder(), r)
	n := awaitNotification(t, center, func(n *notify.Notification) bool {
		return n.Kind == notify.KindApproval
	})
	if w := post(
		t,
		h,
		"/v1/notifications/act",
		ActRequest{ID: n.ID, Action: "deny"},
	); w.Code != http.StatusConflict {
		t.Fatalf("without control = %d %s", w.Code, w.Body)
	}
	w := post(t, h, "/v1/notifications/act", ActRequest{ID: n.ID, Action: "deny", Claim: true})
	if w.Code != http.StatusOK {
		t.Fatalf("claiming = %d %s", w.Code, w.Body)
	}
}

// TestListingsSayWhatJevSaid shows a session's verdict on its last turn,
// that Jev is checking a turn it has not judged yet, and why it could
// not judge one.
func TestListingsSayWhatJevSaid(t *testing.T) {
	results := routine.NewStore(t.TempDir())
	h := &handler{config: Config{Results: results, Audits: true}}
	now := time.Now()
	info := session.Info{
		ID: strings.Repeat("a", 32), Status: session.StatusIdle,
		Ended: &session.Ended{Turn: "t2", Time: now.Add(-time.Minute), Status: event.Done},
	}
	if v := h.audit(info, now); v == nil || v.Verdict != event.VerdictChecking {
		t.Errorf("before: %+v", v)
	}
	if v := h.audit(info, now.Add(time.Hour)); v != nil {
		t.Errorf("checking long after: %+v", v)
	}
	put := func(r routine.Result) {
		r.Routine, r.Target = routine.JevName, info.ID
		if err := results.Put(context.Background(), r); err != nil {
			t.Fatal(err)
		}
	}
	put(routine.Result{Marker: "t2", Error: "jev answered with HTTP status 401"})
	if v := h.audit(info, now); v == nil || v.Verdict != event.VerdictUnavailable ||
		!strings.Contains(v.Reason, "401") {
		t.Errorf("failed: %+v", v)
	}
	data, _ := json.Marshal(map[string]any{"verdicts": []event.Verdict{
		{Turn: "t1", Verdict: event.VerdictNotDone},
		{Turn: "t2", Verdict: event.VerdictVerified},
	}})
	put(routine.Result{Marker: "t2", Data: data})
	if v := h.audit(info, now); v == nil || v.Verdict != event.VerdictVerified {
		t.Errorf("verified: %+v", v)
	}
	info.Parent = &event.Parent{Session: strings.Repeat("b", 32), Call: "c"}
	if v := h.audit(info, now); v != nil {
		t.Errorf("a subagent: %+v", v)
	}
}

type frames struct {
	scanner *bufio.Scanner
}

func openStream(t *testing.T, url string) *frames {
	t.Helper()
	req, err := http.NewRequest(http.MethodGet, url+"/v1/notifications/events", nil)
	if err != nil {
		t.Fatal(err)
	}
	req.Header.Set(HeaderClient, "test")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = resp.Body.Close() })
	f := &frames{scanner: bufio.NewScanner(resp.Body)}
	if first := f.next(t, ""); first.Type != notify.FrameSnapshot {
		t.Fatalf("first frame: %+v", first)
	}
	return f
}

// next returns the next frame, of kind when it is not empty.
func (f *frames) next(t *testing.T, kind string) notify.Frame {
	t.Helper()
	for f.scanner.Scan() {
		var frame notify.Frame
		if err := json.Unmarshal(f.scanner.Bytes(), &frame); err != nil {
			t.Fatal(err)
		}
		if kind == "" || frame.Type == kind {
			return frame
		}
	}
	t.Fatalf("the stream ended: %v", f.scanner.Err())
	return notify.Frame{}
}

func jsonBody(t *testing.T, v any) *bytes.Reader {
	t.Helper()
	data, err := json.Marshal(v)
	if err != nil {
		t.Fatal(err)
	}
	return bytes.NewReader(data)
}

// TestRoutinesRunAsSessions saves a routine, previews schedules, runs
// it now as a session that names it, and lists its last run; a run that
// finishes is a notification, whoever watches.
func TestRoutinesRunAsSessions(t *testing.T) {
	center, err := notify.New(filepath.Join(t.TempDir(), "notifications.json"))
	if err != nil {
		t.Fatal(err)
	}
	provider := &script{}
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(t.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: provider, Window: 100000}, nil
		},
		Changed: func(id, _ string) { center.Changed(id) },
	})
	if err != nil {
		t.Fatal(err)
	}
	center.Sessions = manager
	t.Cleanup(func() { _ = manager.Shutdown() })
	results := routine.NewStore(t.TempDir())
	jobs, err := routine.LoadJobs(filepath.Join(t.TempDir(), "routines.json"))
	if err != nil {
		t.Fatal(err)
	}
	runs := &routine.Runs{
		Jobs:  jobs,
		Store: results,
		Start: func(_ context.Context, job routine.Job) (string, error) {
			id := event.NewID()
			s, err := manager.CreateRun(
				id,
				job.Cwd,
				nil,
				event.Settings{Model: "script", Permissions: event.FullAccess},
				&event.RoutineRun{ID: job.ID, Name: job.Name},
			)
			if err != nil {
				return "", err
			}
			return id, s.Submit(
				"routine",
				event.Input{ID: event.NewID(), Text: job.Prompt, Mode: event.Queue},
			)
		},
	}
	scheduler := &routine.Scheduler{Routines: []routine.Routine{runs}, Store: results, Budget: 5}
	h := Handler(Config{
		Sessions: manager, Dir: t.TempDir(), Results: results, Notifications: center,
		Routines: &RoutinesConfig{Jobs: jobs, Runs: runs},
	}, true, "")

	w := post(
		t,
		h,
		"/v1/routines/preview",
		PreviewRequest{Schedule: routine.Schedule{Cron: "0 9 * * 1-5"}},
	)
	var preview Preview
	if err := json.NewDecoder(w.Body).Decode(&preview); err != nil ||
		preview.Describe != "every weekday at 9:00" || len(preview.Next) != 3 {
		t.Fatalf("preview: %+v, %v", preview, err)
	}
	w = post(t, h, "/v1/routines/preview", PreviewRequest{Schedule: routine.Schedule{Cron: "nope"}})
	if err := json.NewDecoder(w.Body).Decode(&preview); err != nil || preview.Error == "" {
		t.Errorf("a bad schedule: %+v", preview)
	}
	job := routine.Job{
		ID: strings.Repeat("a", 32), Name: "Review the queue", Prompt: "Review open PRs",
		Schedule: routine.Schedule{Cron: "0 9 * * 1-5"}, Cwd: t.TempDir(), Enabled: true,
	}
	if w := post(t, h, "/v1/routines", job); w.Code != http.StatusOK {
		t.Fatalf("put = %d %s", w.Code, w.Body)
	}
	if w := post(t, h, "/v1/routines", routine.Job{ID: job.ID}); w.Code != http.StatusBadRequest {
		t.Errorf("an empty routine = %d", w.Code)
	}
	if w := post(t, h, "/v1/routines/run", RoutineRequest{ID: job.ID}); w.Code != http.StatusOK {
		t.Fatalf("run = %d %s", w.Code, w.Body)
	}
	scheduler.Tick(context.Background())
	list := getRoutines(t, h)
	if len(list.Routines) != 1 || list.Routines[0].Last == nil ||
		list.Routines[0].Last.Session == "" ||
		list.Routines[0].Next == nil ||
		list.Routines[0].Describe != "every weekday at 9:00" {
		t.Fatalf("list: %+v", list)
	}
	info, err := manager.Describe(list.Routines[0].Last.Session)
	if err != nil || info.Routine == nil || info.Routine.ID != job.ID {
		t.Fatalf("the run's session: %+v, %v", info, err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for {
		center.Refresh()
		if n, ok := center.Get(notify.SessionSlot(info.ID)); ok && n.Kind == notify.KindRoutine {
			if n.Title != "Routine finished" || !strings.HasPrefix(n.Detail, "Review the queue") {
				t.Errorf("notification: %+v", n)
			}
			break
		}
		if time.Now().After(deadline) {
			t.Fatalf("no notification: %+v", center.List())
		}
		time.Sleep(10 * time.Millisecond)
	}
	if w := post(t, h, "/v1/routines/delete", RoutineRequest{ID: job.ID}); w.Code != http.StatusOK {
		t.Fatalf("delete = %d", w.Code)
	}
	if w := post(
		t,
		h,
		"/v1/routines/run",
		RoutineRequest{ID: job.ID},
	); w.Code != http.StatusNotFound {
		t.Errorf("run a deleted routine = %d", w.Code)
	}
}

func getRoutines(t *testing.T, h http.Handler) Routines {
	t.Helper()
	r := httptest.NewRequest(http.MethodGet, "/v1/routines", nil)
	r.Header.Set(HeaderClient, "test")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	var list Routines
	if err := json.NewDecoder(w.Body).Decode(&list); err != nil {
		t.Fatal(err)
	}
	return list
}
