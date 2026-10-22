package server

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestArchiveEndpointOptionalBody(t *testing.T) {
	for _, body := range []string{"", "{}", `{"keep_workspace":true}`, `{"force":true}`} {
		t.Run(body, func(t *testing.T) {
			m, _ := newManager(t)
			h := Handler(Config{Sessions: m, Dir: t.TempDir()}, true, "")
			id := event.NewID()
			s, err := m.Create(id, t.TempDir(), nil, event.Settings{}, nil)
			if err != nil {
				t.Fatal(err)
			}
			r := httptest.NewRequest(
				http.MethodPost,
				"/v1/sessions/"+id+"/close",
				strings.NewReader(body),
			)
			r.Header.Set(HeaderClient, "test")
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != http.StatusOK {
				t.Fatalf("close: %d %s", w.Code, w.Body)
			}
			if s.Info().Status != "closed" {
				t.Fatal("session not archived")
			}
		})
	}
}

func TestArchiveReviewEndpoint(t *testing.T) {
	for _, body := range []string{`{"review":{"summary":"approved","labels":[" GO "]}}`, `{"review":{"summary":""}}`, `{"review":{"summary":"ok"},"keep_workspace":true}`} {
		t.Run(body, func(t *testing.T) {
			m, _ := newManager(t)
			h := Handler(Config{Sessions: m, Dir: t.TempDir()}, true, "")
			id := event.NewID()
			s, err := m.Create(id, t.TempDir(), nil, event.Settings{}, nil)
			if err != nil {
				t.Fatal(err)
			}
			r := httptest.NewRequest(
				http.MethodPost,
				"/v1/sessions/"+id+"/close",
				strings.NewReader(body),
			)
			r.Header.Set(HeaderClient, "test")
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			valid := strings.Contains(body, "approved")
			if valid &&
				(w.Code != http.StatusOK || s.Info().Review == nil || s.Info().Review.Client != "test") {
				t.Fatalf("review: %d %s", w.Code, w.Body)
			}
			if !valid && (w.Code != http.StatusBadRequest || s.Info().Review != nil) {
				t.Fatalf("invalid: %d %s", w.Code, w.Body)
			}
		})
	}
}
