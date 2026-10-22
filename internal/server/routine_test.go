package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

// TestListCarriesLabels shows each session with what the label routine
// last wrote of it; a session without a label has none.
func TestListCarriesLabels(t *testing.T) {
	manager, _ := newManager(t)
	results := routine.NewStore(t.TempDir())
	config := Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
		Results:  results,
	}
	h := Handler(config, true, "")
	labelled, plain := strings.Repeat("a", 32), strings.Repeat("b", 32)
	for _, id := range []string{labelled, plain} {
		if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
			t.Fatalf("create = %d %s", w.Code, w.Body)
		}
	}
	data, err := json.Marshal(event.Label{Title: "Fix the race", Summary: "Done.", State: "done"})
	if err != nil {
		t.Fatal(err)
	}
	result := routine.Result{
		Routine: routine.LabelName, Target: labelled, Time: time.Now(), Data: data,
	}
	if err := results.Put(context.Background(), result); err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest(http.MethodGet, "/v1/sessions", nil)
	r.Header.Set(HeaderClient, "test")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	var infos []session.Info
	if err := json.NewDecoder(w.Body).Decode(&infos); err != nil {
		t.Fatal(err)
	}
	for _, info := range infos {
		switch info.ID {
		case labelled:
			if info.Label == nil || info.Label.Title != "Fix the race" {
				t.Errorf("labelled: %+v", info.Label)
			}
		case plain:
			if info.Label != nil {
				t.Errorf("plain: %+v", info.Label)
			}
		}
	}
}

// TestMetaWinsOverTheLabel lets any client set a session's title and
// description without control; listings show them beside the label,
// which keeps its own, and an empty title clears back to the label's.
func TestMetaWinsOverTheLabel(t *testing.T) {
	manager, _ := newManager(t)
	results := routine.NewStore(t.TempDir())
	h := Handler(Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
		Results:  results,
	}, true, "")
	id := strings.Repeat("a", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("owner")
	data, err := json.Marshal(event.Label{
		Title: "Auto title", Description: "Auto description.", Summary: "Done.", State: "done",
	})
	if err != nil {
		t.Fatal(err)
	}
	result := routine.Result{Routine: routine.LabelName, Target: id, Time: time.Now(), Data: data}
	if err := results.Put(context.Background(), result); err != nil {
		t.Fatal(err)
	}
	w := post(t, h, "/v1/sessions/"+id+"/meta",
		map[string]string{"title": "Mine", "description": "What I want."})
	if w.Code != http.StatusOK {
		t.Fatalf("meta = %d %s", w.Code, w.Body)
	}
	info := listed(t, h)
	if info.Title != "Mine" || info.Meta == nil || info.Meta.Title.Client != "test" ||
		info.Meta.Description.Text != "What I want." || info.Label == nil ||
		info.Label.Title != "Auto title" || info.Label.Description != "Auto description." ||
		info.Controller != "owner" {
		t.Fatalf("info = %+v, meta %+v, label %+v", info, info.Meta, info.Label)
	}
	if w := post(t, h, "/v1/sessions/"+id+"/meta", map[string]string{"title": ""}); w.Code !=
		http.StatusOK {
		t.Fatalf("clear = %d %s", w.Code, w.Body)
	}
	if info := listed(t, h); info.Meta.Title != nil || info.Meta.Description == nil {
		t.Fatalf("after clearing: %+v", info.Meta)
	}
	if w := post(t, h, "/v1/sessions/"+id+"/meta", map[string]string{}); w.Code !=
		http.StatusBadRequest {
		t.Fatalf("empty change = %d %s", w.Code, w.Body)
	}
}

func TestRootLabelWinsOverLegacyResult(t *testing.T) {
	results := routine.NewStore(t.TempDir())
	id := event.NewID()
	if err := results.Put(context.Background(), routine.Result{
		Routine: routine.LabelName, Target: id,
		Data: json.RawMessage(`{"title":"Stale","summary":"Old summary","state":"working"}`),
	}); err != nil {
		t.Fatal(err)
	}
	h := &handler{config: Config{Results: results}}
	infos := []session.Info{{ID: id, Label: &event.Label{
		Title: "Accepted", Summary: "Root log owns this", State: event.LabelDone,
	}}}
	h.labels(infos)
	if infos[0].Label.Title != "Accepted" || infos[0].Label.Summary != "Root log owns this" {
		t.Fatalf("legacy routine data replaced accepted root content: %+v", infos[0].Label)
	}
}

func listed(t *testing.T, h http.Handler) session.Info {
	t.Helper()
	r := httptest.NewRequest(http.MethodGet, "/v1/sessions", nil)
	r.Header.Set(HeaderClient, "test")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	var infos []session.Info
	if err := json.NewDecoder(w.Body).Decode(&infos); err != nil || len(infos) != 1 {
		t.Fatalf("list = %s, %v", w.Body, err)
	}
	return infos[0]
}
