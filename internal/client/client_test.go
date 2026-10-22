package client

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

const token = "secret-token"

// echo answers every request with the last user message.
type echo struct{}

func (echo) Model() string { return "echo" }

func (echo) Complete(
	_ context.Context,
	request llm.Request,
	stream llm.Stream,
) (llm.Response, error) {
	text := "echo: " + request.Messages[len(request.Messages)-1].Text
	stream.Text(text)
	return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: text}}, nil
}

type testServer struct {
	http   *httptest.Server
	client *Client
}

func start(t *testing.T) *testServer {
	t.Helper()
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(t.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: echo{}, Window: 100000}, nil
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	config := server.Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "echo", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
		Build:    "test",
	}
	ts := httptest.NewServer(server.Handler(config, false, token))
	t.Cleanup(func() {
		ts.CloseClientConnections()
		ts.Close()
		_ = manager.Shutdown()
	})
	c, err := Remote(ts.URL, token, "a")
	if err != nil {
		t.Fatal(err)
	}
	return &testServer{http: ts, client: c}
}

func (s *testServer) create(t *testing.T) string {
	t.Helper()
	id := event.NewID()
	if _, err := s.client.Create(t.Context(), server.CreateRequest{ID: id}); err != nil {
		t.Fatal(err)
	}
	return id
}

// collect follows a session until stop returns true for an event.
func collect(t *testing.T, c *Client, o FollowOptions, stop func(event.Event) bool) []event.Event {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 10*time.Second)
	defer cancel()
	var events []event.Event
	errStop := errors.New("stop")
	err := c.Follow(ctx, o, func(e event.Event) error {
		events = append(events, e)
		if stop(e) {
			return errStop
		}
		return nil
	})
	if !errors.Is(err, errStop) {
		t.Fatalf("follow: %v", err)
	}
	return events
}

func TestAskFlowOverHTTP(t *testing.T) {
	s := start(t)
	id := s.create(t)
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "hello"}
	submitted := false
	events := collect(t, s.client, FollowOptions{Session: id, Claim: true},
		func(e event.Event) bool {
			if e.Type == event.TypeLive && !submitted {
				submitted = true
				if err := s.client.Submit(t.Context(), id, input); err != nil {
					t.Fatal(err)
				}
			}
			return e.Type == event.TypeTurnEnd
		})
	var answer string
	for _, e := range events {
		if e.Type == event.TypeMessage && e.Message.Role == llm.Assistant {
			answer = e.Message.Text
		}
	}
	if answer != "echo: hello" {
		t.Fatalf("answer = %q", answer)
	}
	// a retry of the same input is accepted without effect.
	if err := s.client.Submit(t.Context(), id, input); err != nil {
		t.Fatal(err)
	}
	infos, err := s.client.List(t.Context())
	if err != nil || len(infos) != 1 || infos[0].Status != session.StatusIdle {
		t.Fatalf("list = %+v, %v", infos, err)
	}
}

func TestConfigureOverHTTP(t *testing.T) {
	s := start(t)
	id := s.create(t)
	models, err := s.client.Models(t.Context())
	if err != nil || len(models.Efforts) == 0 {
		t.Fatalf("models = %+v, %v", models, err)
	}
	configured := false
	events := collect(t, s.client, FollowOptions{Session: id, Claim: true},
		func(e event.Event) bool {
			if e.Type == event.TypeLive && !configured {
				configured = true
				change := event.Change{Effort: "high"}
				if err := s.client.Configure(t.Context(), id, change); err != nil {
					t.Fatal(err)
				}
			}
			return e.Type == event.TypeSettings
		})
	if last := events[len(events)-1]; last.Settings.Effort != "high" {
		t.Fatalf("settings = %+v", last.Settings)
	}
}

func TestSetMetaOverHTTP(t *testing.T) {
	s := start(t)
	id := s.create(t)
	title := "Renamed"
	if err := s.client.SetMeta(t.Context(), id, event.MetaChange{Title: &title}); err != nil {
		t.Fatal(err)
	}
	infos, err := s.client.List(t.Context())
	if err != nil || len(infos) != 1 || infos[0].Title != title || infos[0].Meta == nil ||
		infos[0].Meta.Title.Client != "a" {
		t.Fatalf("list = %+v, %v", infos, err)
	}
}

func TestChangesOverHTTP(t *testing.T) {
	s := start(t)
	id := s.create(t)
	changes, err := s.client.Changes(t.Context(), id)
	if err != nil || changes == nil || len(changes) != 0 {
		t.Fatalf("changes = %+v, %v", changes, err)
	}
	if _, err := s.client.Changes(t.Context(), event.NewID()); err == nil {
		t.Fatal("changes of a missing session")
	}
}

func TestFollowResumesAfterTheLastEvent(t *testing.T) {
	s := start(t)
	id := s.create(t)
	if err := s.client.Submit(
		t.Context(),
		id,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "one"},
	); err != nil {
		t.Fatal(err)
	}
	first := collect(t, s.client, FollowOptions{Session: id},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd })
	last := first[len(first)-1].Seq
	if err := s.client.Submit(
		t.Context(),
		id,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "two"},
	); err != nil {
		t.Fatal(err)
	}
	second := collect(t, s.client, FollowOptions{Session: id, After: last},
		func(e event.Event) bool { return e.Type == event.TypeTurnEnd })
	if second[0].Seq != last+1 {
		t.Fatalf("resumed at %d after %d", second[0].Seq, last)
	}
}

func TestFollowReportsALostConnection(t *testing.T) {
	s := start(t)
	id := s.create(t)
	var (
		once    sync.Once
		changes []bool
	)
	o := FollowOptions{Session: id, OnConnection: func(up bool) { changes = append(changes, up) }}
	lives := 0
	collect(t, s.client, o, func(e event.Event) bool {
		if e.Type == event.TypeLive {
			lives++
			once.Do(s.http.CloseClientConnections)
		}
		return lives == 2
	})
	if len(changes) != 2 || changes[0] || !changes[1] {
		t.Fatalf("connection changes = %v", changes)
	}
}

func TestReconnectionDoesNotTakeControlBack(t *testing.T) {
	s := start(t)
	id := s.create(t)
	b, err := Remote(s.http.URL, token, "b")
	if err != nil {
		t.Fatal(err)
	}
	var once sync.Once
	lives := 0
	collect(t, s.client, FollowOptions{Session: id, Claim: true}, func(e event.Event) bool {
		if e.Type == event.TypeLive {
			lives++
			once.Do(func() {
				if err := b.Claim(t.Context(), id); err != nil {
					t.Fatal(err)
				}
				s.http.CloseClientConnections()
			})
		}
		return lives == 2
	})
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "x"}
	if err := s.client.Submit(t.Context(), id, input); !IsCode(err, server.CodeNotController) {
		t.Fatalf("a reconnected client took control back: %v", err)
	}
	if err := s.client.Close(t.Context(), id); !IsCode(err, server.CodeNotController) {
		t.Fatalf("a client without control closed the session: %v", err)
	}
}

func TestFollowRefusesACursorPastTheLog(t *testing.T) {
	s := start(t)
	id := s.create(t)
	err := s.client.Follow(
		t.Context(),
		FollowOptions{Session: id, After: 99},
		func(event.Event) error {
			return nil
		},
	)
	if !IsCode(err, server.CodeCursor) {
		t.Fatalf("follow: %v", err)
	}
}

func TestTokenAndOriginAreChecked(t *testing.T) {
	s := start(t)
	wrong, err := Remote(s.http.URL, "wrong", "a")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := wrong.List(t.Context()); !IsCode(err, server.CodeUnauthorized) {
		t.Fatalf("wrong token: %v", err)
	}
	request, _ := http.NewRequest(http.MethodGet, s.http.URL+"/v1/sessions", nil)
	request.Header.Set("Authorization", "Bearer "+token)
	request.Header.Set("Origin", "https://example.com")
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	_ = response.Body.Close()
	if response.StatusCode != http.StatusForbidden {
		t.Fatalf("browser request = %d", response.StatusCode)
	}
	if err := s.client.Shutdown(t.Context()); !IsCode(err, server.CodeForbidden) {
		t.Fatalf("remote shutdown: %v", err)
	}
}

func TestRemoteRefusesRedirects(t *testing.T) {
	target := start(t)
	redirect := httptest.NewServer(
		http.RedirectHandler(target.http.URL+"/v1/sessions", http.StatusFound),
	)
	t.Cleanup(redirect.Close)
	c, err := Remote(redirect.URL, token, "a")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := c.List(t.Context()); err == nil {
		t.Fatal("followed a redirect")
	}
}

func TestSocketClient(t *testing.T) {
	dir, err := os.MkdirTemp("", "ev")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	path := filepath.Join(dir, "s.sock")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	ts := &http.Server{Handler: server.Handler(server.Config{Build: "b"}, true, "")}
	go func() { _ = ts.Serve(listener) }()
	t.Cleanup(func() { _ = ts.Close() })
	info, err := Socket(path, "a").Info(t.Context())
	if err != nil || info.API != server.API || info.Build != "b" {
		t.Fatalf("info = %+v, %v", info, err)
	}
}

func TestStreamFailsWhenHeadersDoNotArrive(t *testing.T) {
	defer func(old time.Duration) { headerTimeout = old }(headerTimeout)
	headerTimeout = 100 * time.Millisecond
	release := make(chan struct{})
	frozen := httptest.NewServer(http.HandlerFunc(func(http.ResponseWriter, *http.Request) {
		<-release
	}))
	defer frozen.Close()
	defer close(release)
	c, err := Remote(frozen.URL, token, "a")
	if err != nil {
		t.Fatal(err)
	}
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	o := FollowOptions{Session: event.NewID()}
	err = c.follow(ctx, &o, func(event.Event) error { return nil })
	if err == nil || ctx.Err() != nil {
		t.Fatalf("follow of a frozen server = %v, context %v", err, ctx.Err())
	}
}

func TestVoiceEventsReachTheLogAsTheirClient(t *testing.T) {
	s := start(t)
	id := s.create(t)
	ctx := t.Context()
	if err := s.client.Voice(
		ctx,
		id,
		event.Voice{Action: event.VoiceStart, By: "spoofed"},
	); err != nil {
		t.Fatal(err)
	}
	err := s.client.Voice(
		ctx,
		id,
		event.Voice{Action: event.VoiceUtterance, Role: "robot", Text: "x"},
	)
	if !IsCode(err, server.CodeInvalid) {
		t.Fatalf("bad line: %v", err)
	}
	got := make(chan event.Voice, 1)
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	_ = s.client.Follow(ctx, FollowOptions{Session: id}, func(e event.Event) error {
		if e.Type == event.TypeVoice {
			got <- *e.Voice
			return errors.New("seen")
		}
		return nil
	})
	if v := <-got; v.Action != event.VoiceStart || v.By != "a" {
		t.Fatalf("voice = %+v", v)
	}
}

func TestSSHMachineEndpoint(t *testing.T) {
	path := filepath.Join(t.TempDir(), "s")
	listener, err := net.Listen("unix", path)
	if err != nil {
		t.Fatal(err)
	}
	remote := &http.Server{
		Handler: http.HandlerFunc(
			func(w http.ResponseWriter, _ *http.Request) { _, _ = w.Write([]byte(`{"api":7}`)) },
		),
		ReadHeaderTimeout: time.Second,
	}
	go func() { _ = remote.Serve(listener) }()
	defer func() { _ = remote.Close() }()
	c, err := Machine(server.Machine{Name: "ssh:mini", Unix: path}, "test")
	if err != nil {
		t.Fatal(err)
	}
	if _, err := c.Check(t.Context()); err != nil {
		t.Fatal(err)
	}
	if _, err := Remote("unix://"+path, "", "test"); err == nil {
		t.Fatal("general URL parser accepted Unix")
	}
	for _, m := range []server.Machine{{Name: "mini", Unix: path}, {Name: "ssh:mini", Unix: "relative"}, {Name: "ssh:mini", Unix: path, URL: "http://host"}} {
		if _, err := Machine(m, "test"); err == nil {
			t.Fatalf("accepted %+v", m)
		}
	}
}
