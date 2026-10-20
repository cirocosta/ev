package server

import (
	"net/http"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestConditionalTitleResetPreservesUnseenRename(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(Config{
		Sessions: manager, Dir: t.TempDir(),
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
	}, true, "")
	id := strings.Repeat("a", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create: %d %s", w.Code, w.Body)
	}
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	if err := s.SetMeta(
		"viewer",
		event.MetaChange{Title: new("test"), Description: new("My goal")},
	); err != nil {
		t.Fatal(err)
	}
	before := s.Info().Meta.Title
	// the rename is committed, but its stream event has not reached the viewer.
	if err := s.SetMeta("other", event.MetaChange{Title: new("Newer edit")}); err != nil {
		t.Fatal(err)
	}
	path := "/v1/sessions/" + id + "/meta"
	reset := map[string]any{"title": "", "if_title": before}
	if w := post(t, h, path, reset); w.Code != http.StatusOK {
		t.Fatalf("conditional reset: %d %s", w.Code, w.Body)
	}
	if got := s.Info().Meta.Title; got == nil || got.Text != "Newer edit" {
		t.Fatalf("reset discarded an unseen rename: %+v", got)
	}
	// the same text and client still form a newer edit when its time changed.
	if err := s.SetMeta("viewer", event.MetaChange{Title: new("test")}); err != nil {
		t.Fatal(err)
	}
	if w := post(t, h, path, reset); w.Code != http.StatusOK {
		t.Fatalf("stale reset: %d %s", w.Code, w.Body)
	}
	if got := s.Info().Meta.Title; got == nil || got.Text != "test" ||
		!got.Time.After(before.Time) {
		t.Fatalf("reset discarded a newer version: %+v", got)
	}
	reset["if_title"] = s.Info().Meta.Title
	if w := post(t, h, path, reset); w.Code != http.StatusOK {
		t.Fatalf("matching reset: %d %s", w.Code, w.Body)
	}
	if meta := s.Info().Meta; meta.Title != nil || meta.Description.Text != "My goal" {
		t.Fatalf("matching reset: %+v", meta)
	}
}
