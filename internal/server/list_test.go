package server

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func listWith(h http.Handler, match string) *httptest.ResponseRecorder {
	r := httptest.NewRequest(http.MethodGet, "/v1/sessions", nil)
	if match != "" {
		r.Header.Set("If-None-Match", match)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func TestListAnswersNotModifiedForItsETag(t *testing.T) {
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
	first := listWith(h, "")
	tag := first.Header().Get("ETag")
	if first.Code != http.StatusOK || !strings.HasPrefix(tag, `"`) ||
		!strings.Contains(first.Body.String(), strings.Repeat("a", 32)) {
		t.Fatalf("list = %d %q %s", first.Code, tag, first.Body)
	}
	for _, match := range []string{tag, `"x", ` + tag, "W/" + tag, "*"} {
		w := listWith(h, match)
		if w.Code != http.StatusNotModified || w.Body.Len() != 0 || w.Header().Get("ETag") != tag {
			t.Fatalf("If-None-Match %s = %d %q %q", match, w.Code, w.Header().Get("ETag"), w.Body)
		}
	}
	w := listWith(h, `"stale"`)
	if w.Code != http.StatusOK || w.Header().Get("ETag") != tag ||
		w.Body.String() != first.Body.String() {
		t.Fatalf("stale tag = %d %q %s", w.Code, w.Header().Get("ETag"), w.Body)
	}

	if w := post(
		t,
		h,
		"/v1/sessions",
		CreateRequest{ID: strings.Repeat("b", 32)},
	); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	w = listWith(h, tag)
	if w.Code != http.StatusOK || w.Header().Get("ETag") == tag ||
		!strings.Contains(w.Body.String(), strings.Repeat("b", 32)) {
		t.Fatalf("after a change = %d %q %s", w.Code, w.Header().Get("ETag"), w.Body)
	}
}
