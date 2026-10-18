package server

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func get(h http.Handler, path, client string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(http.MethodGet, path, nil)
	if client != "" {
		r.Header.Set(HeaderClient, client)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func TestActivityNeedsAClientAndAWindow(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	for _, c := range []struct{ path, client string }{
		{"/v1/activity", ""},
		{"/v1/activity?since=yesterday", "test"},
		{"/v1/activity?since=-1h", "test"},
	} {
		w := get(h, c.path, c.client)
		var body ErrorBody
		_ = json.NewDecoder(w.Body).Decode(&body)
		if w.Code != http.StatusBadRequest || body.Code != CodeInvalid {
			t.Fatalf("%s = %d %+v", c.path, w.Code, body)
		}
	}
}

func TestActivityDefaultsToTheLastHour(t *testing.T) {
	manager, _ := newManager(t)
	config := Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
	}
	h := Handler(config, true, "")
	if w := post(
		t,
		h,
		"/v1/sessions",
		CreateRequest{ID: strings.Repeat("a", 32)},
	); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	fixed := time.Date(2026, 1, 2, 3, 4, 5, 0, time.UTC)
	for path, since := range map[string]func(now time.Time) time.Time{
		"/v1/activity":                            func(now time.Time) time.Time { return now.Add(-time.Hour) },
		"/v1/activity?since=10m":                  func(now time.Time) time.Time { return now.Add(-10 * time.Minute) },
		"/v1/activity?since=2026-01-02T03:04:05Z": func(time.Time) time.Time { return fixed },
	} {
		w := get(h, path, "test")
		if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), `"sessions":[]`) {
			t.Fatalf("%s = %d %s", path, w.Code, w.Body)
		}
		var reply ActivityReply
		if err := json.NewDecoder(w.Body).Decode(&reply); err != nil {
			t.Fatal(err)
		}
		if want := since(reply.Now); !reply.Since.Equal(want) {
			t.Fatalf("%s: since = %v, want %v", path, reply.Since, want)
		}
	}
}
