package client

import (
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
)

func TestArchiveChoicesAreExplicit(t *testing.T) {
	for _, choice := range []struct {
		name        string
		keep, force bool
	}{
		{name: "safe cleanup"},
		{name: "keep workspace", keep: true},
		{name: "discard confirmed", force: true},
	} {
		t.Run(choice.name, func(t *testing.T) {
			calls := 0
			s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path == "/v1/info" {
					_, _ = w.Write([]byte(`{"capabilities":["session-archive"]}`))
					return
				}
				calls++
				if r.Method != http.MethodPost || r.URL.Path != "/v1/sessions/session/close" {
					t.Errorf("unexpected request: %s %s", r.Method, r.URL.Path)
				}
				var body struct {
					Keep  bool `json:"keep_workspace"`
					Force bool `json:"force"`
				}
				// safe cleanup sends no body, as older clients did.
				if err := json.NewDecoder(r.Body).Decode(&body); err != nil &&
					!errors.Is(err, io.EOF) {
					t.Error(err)
				}
				if body.Keep != choice.keep || body.Force != choice.force {
					t.Errorf("archive choices = %+v", body)
				}
				_, _ = w.Write([]byte("{}\n"))
			}))
			defer s.Close()
			c, err := Remote(s.URL, "", "test")
			if err != nil {
				t.Fatal(err)
			}
			if err := c.Archive(t.Context(), "session", choice.keep, choice.force); err != nil {
				t.Fatal(err)
			}
			if calls != 1 {
				t.Fatalf("archive sent %d requests", calls)
			}
		})
	}
}

func TestArchiveRefusesLegacyServerWithoutPosting(t *testing.T) {
	posts := 0
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method == http.MethodPost {
			posts++
		}
		_, _ = w.Write([]byte(`{}`))
	}))
	defer s.Close()
	c, err := Remote(s.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	if err := c.Archive(t.Context(), "session", false, true); err == nil {
		t.Fatal("legacy server silently ignored archive disposition")
	}
	if posts != 0 {
		t.Fatalf("legacy server received %d mutation requests", posts)
	}
}

func TestPlainArchiveStillClosesOnLegacyServer(t *testing.T) {
	posts := 0
	s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/info" {
			t.Error("a plain archive needs no capability check")
		}
		if r.Method == http.MethodPost {
			posts++
		}
		_, _ = w.Write([]byte(`{}`))
	}))
	defer s.Close()
	c, err := Remote(s.URL, "", "test")
	if err != nil {
		t.Fatal(err)
	}
	if err := c.Archive(t.Context(), "session", false, false); err != nil || posts != 1 {
		t.Fatalf("err = %v, posts = %d", err, posts)
	}
}

func TestReviewedArchiveCapabilityAndPayload(t *testing.T) {
	for _, capability := range []bool{false, true} {
		t.Run(fmt.Sprint(capability), func(t *testing.T) {
			posts := 0
			s := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path == "/v1/info" {
					if capability {
						_, _ = w.Write([]byte(`{"capabilities":["archive-review"]}`))
					} else {
						_, _ = w.Write([]byte(`{}`))
					}
					return
				}
				posts++
				var request server.CloseRequest
				if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
					t.Error(err)
				}
				if request.Review == nil || request.Review.Summary != "approved" ||
					!request.Force ||
					request.KeepWorkspace {
					t.Errorf("request: %+v", request)
				}
				_, _ = w.Write([]byte(`{}`))
			}))
			defer s.Close()
			c, err := Remote(s.URL, "", "test")
			if err != nil {
				t.Fatal(err)
			}
			err = c.ArchiveReviewed(
				t.Context(),
				"session",
				&event.ArchiveReview{Summary: "approved"},
				true,
			)
			if capability && (err != nil || posts != 1) {
				t.Fatalf("archive: %v posts=%d", err, posts)
			}
			if !capability && (err == nil || posts != 0) {
				t.Fatalf("legacy: %v posts=%d", err, posts)
			}
		})
	}
}
