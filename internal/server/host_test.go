package server

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/session"
)

func TestHostCountsLoadedSessions(t *testing.T) {
	infos := []session.Info{
		{Status: session.StatusRunning, Shells: 2},
		{Status: session.StatusIdle},
		{Status: session.StatusIdle, Shells: 1},
		{Status: session.StatusApproval},
		{Status: session.StatusClosed, Shells: 5},
	}
	m := machine{load1: 0.42, memTotal: 1 << 30, memAvailable: 1 << 29, uptime: 3600}
	host := newHost("/work", m, infos)
	want := Counts{Running: 1, Approval: 1, Idle: 2}
	if host.Sessions != want || host.Shells != 3 {
		t.Fatalf("sessions = %+v, shells = %d", host.Sessions, host.Shells)
	}
	if host.Load1 != 0.42 || host.MemTotal != 1<<30 || host.MemAvailable != 1<<29 ||
		host.Uptime != 3600 ||
		host.Dir != "/work" || host.CPUs < 1 || host.OS == "" || host.Arch == "" {
		t.Fatalf("host = %+v", host)
	}
}

// TestHostOmitsWhatTheMachineDidNotReport keeps the JSON of older
// servers: a fact the machine did not report has no field.
func TestHostOmitsWhatTheMachineDidNotReport(t *testing.T) {
	b, err := json.Marshal(newHost("/work", machine{}, nil))
	if err != nil {
		t.Fatal(err)
	}
	for _, field := range []string{"mem_total", "mem_available", "uptime"} {
		if strings.Contains(string(b), `"`+field+`"`) {
			t.Fatalf("%s present in %s", field, b)
		}
	}
	if !strings.Contains(string(b), `"load1":0`) {
		t.Fatalf("load1 missing in %s", b)
	}
}

func newManager(t *testing.T) (*session.Manager, string) {
	t.Helper()
	dir := filepath.Join(t.TempDir(), "sessions")
	manager, err := session.NewManager(session.Deps{
		Dir:      dir,
		Provider: func(event.Settings) (llm.Provider, error) { return nil, os.ErrInvalid },
		Window:   func(string) int { return 100000 },
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	return manager, dir
}

func post(t *testing.T, h http.Handler, path string, body any) *httptest.ResponseRecorder {
	t.Helper()
	b, err := json.Marshal(body)
	if err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest(http.MethodPost, path, bytes.NewReader(b))
	r.Header.Set(HeaderClient, "test")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

// TestInfoReportsTheHost counts the loaded sessions and leaves the log of
// an unloaded one alone, even when it cannot be read.
func TestInfoReportsTheHost(t *testing.T) {
	manager, dir := newManager(t)
	unreadable := filepath.Join(dir, strings.Repeat("f", 32)+".jsonl")
	if err := os.WriteFile(unreadable, []byte("{"), 0); err != nil {
		t.Fatal(err)
	}
	config := Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
		Build:    "b",
	}
	h := Handler(config, true, "")
	for _, id := range []string{strings.Repeat("a", 32), strings.Repeat("b", 32)} {
		if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
			t.Fatalf("create = %d %s", w.Code, w.Body)
		}
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/v1/info", nil))
	var info Info
	if err := json.NewDecoder(w.Body).Decode(&info); err != nil || w.Code != http.StatusOK {
		t.Fatalf("info = %d, %v", w.Code, err)
	}
	if info.API != API || info.Host == nil {
		t.Fatalf("info = %+v", info)
	}
	if info.Host.CPUs < 1 || info.Host.Dir != config.Dir ||
		info.Host.Sessions != (Counts{Idle: 2}) {
		t.Fatalf("host = %+v", *info.Host)
	}
}

func TestSubagentsCannotStartSubagents(t *testing.T) {
	manager, _ := newManager(t)
	config := Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
	}
	h := Handler(config, true, "")
	parent, child := strings.Repeat("a", 32), strings.Repeat("b", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: parent}); w.Code != http.StatusOK {
		t.Fatalf("create parent = %d %s", w.Code, w.Body)
	}
	link := &event.Parent{Session: parent, Call: "call_1"}
	if w := post(
		t,
		h,
		"/v1/sessions",
		CreateRequest{ID: child, Parent: link},
	); w.Code != http.StatusOK {
		t.Fatalf("create child = %d %s", w.Code, w.Body)
	}
	nested := &event.Parent{Session: child, Call: "call_2"}
	w := post(t, h, "/v1/sessions", CreateRequest{ID: strings.Repeat("c", 32), Parent: nested})
	var body ErrorBody
	_ = json.NewDecoder(w.Body).Decode(&body)
	if w.Code != http.StatusBadRequest || body.Code != CodeInvalid ||
		body.Error != session.ErrNested.Error() {
		t.Fatalf("nested create = %d %+v", w.Code, body)
	}
}
