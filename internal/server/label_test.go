package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/routine"
)

type labelModel struct{}

func (labelModel) Model() string { return "label" }
func (labelModel) Complete(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
	return llm.Response{
		Message: llm.Message{
			Role: llm.Assistant,
			Text: `{"label":{"title":"New title","description":"New description","summary":"New summary","briefing":"Fixed the race. Review remains.","state":"done"},"milestones":[]}`,
		},
	}, nil
}

func TestRefreshLabelEndpoint(t *testing.T) {
	manager, _ := newManager(t)
	results := routine.NewStore(t.TempDir())
	labels := &routine.Scheduler{
		Store:  results,
		Budget: 10,
		Routines: []routine.Routine{
			&routine.Label{
				Sessions: manager,
				Provider: func() (llm.Provider, error) { return labelModel{}, nil },
			},
		},
	}
	config := Config{
		Sessions: manager,
		Results:  results,
		Labels:   labels,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
	}
	h := Handler(config, true, "")
	id := strings.Repeat("a", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create: %d %s", w.Code, w.Body)
	}
	if w := post(
		t,
		h,
		"/v1/sessions/"+id+"/meta",
		event.MetaChange{Title: new("My title"), Description: new("My description")},
	); w.Code != http.StatusOK {
		t.Fatal(w.Body)
	}
	if w := get(h, "/v1/info", ""); !strings.Contains(w.Body.String(), `"label-refresh"`) {
		t.Fatalf("info without the capability: %s", w.Body)
	}
	// a listing made before the refresh must not be reused after it.
	if w := get(h, "/v1/sessions", "test"); strings.Contains(w.Body.String(), "New summary") {
		t.Fatalf("listing before: %s", w.Body)
	}
	if w := post(t, h, "/v1/sessions/"+id+"/input", event.Input{
		ID: event.NewID(), Mode: event.Queue, Text: "Summarize this recorded request",
	}); w.Code != http.StatusOK {
		t.Fatal(w.Body)
	}
	root, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	waitFor(t, "root turn end", func() bool { return root.Info().Ended != nil })
	path := "/v1/sessions/" + id + "/label"
	w := post(t, h, path, nil)
	var label event.Label
	if err := json.Unmarshal(
		w.Body.Bytes(),
		&label,
	); err != nil || w.Code != http.StatusOK || label.Title != "New title" ||
		label.Summary != "New summary" {
		t.Fatalf("refresh: %d %s: %v", w.Code, w.Body, err)
	}
	if w := get(h, "/v1/sessions", "test"); !strings.Contains(w.Body.String(), "New summary") ||
		!strings.Contains(w.Body.String(), "My title") ||
		!strings.Contains(w.Body.String(), "Fixed the race. Review remains.") {
		t.Fatalf("listing after: %s", w.Body)
	}
	withoutCache := config
	withoutCache.Results = nil
	if w := get(
		Handler(withoutCache, true, ""),
		"/v1/sessions",
		"test",
	); !strings.Contains(
		w.Body.String(),
		"New summary",
	) {
		t.Fatalf("accepted root label depended on routine cache: %s", w.Body)
	}
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	if info := s.Info(); info.Meta == nil || info.Meta.Title == nil ||
		info.Meta.Description == nil ||
		info.Meta.Title.Text != "My title" ||
		info.Meta.Description.Text != "My description" {
		t.Fatalf("meta changed: %+v", info.Meta)
	}
	cases := []struct {
		name, path, client string
		status             int
	}{
		{"missing client", path, "", http.StatusBadRequest},
		{"bad id", "/v1/sessions/not-an-id/label", "test", http.StatusNotFound},
		{
			"missing session",
			"/v1/sessions/" + strings.Repeat("b", 32) + "/label",
			"test",
			http.StatusNotFound,
		},
	}
	for _, tt := range cases {
		t.Run(tt.name, func(t *testing.T) {
			r := httptest.NewRequest(http.MethodPost, tt.path, nil)
			r.Header.Set(HeaderClient, tt.client)
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != tt.status {
				t.Fatalf("status %d: %s", w.Code, w.Body)
			}
		})
	}
	config.Labels = nil
	h = Handler(config, true, "")
	if w := post(t, h, path, nil); w.Code != http.StatusServiceUnavailable {
		t.Fatalf("disabled: %d %s", w.Code, w.Body)
	}
	if w := get(h, "/v1/info", ""); strings.Contains(w.Body.String(), `"label-refresh"`) {
		t.Fatalf("info with the capability while labels are off: %s", w.Body)
	}
}
