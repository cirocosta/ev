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
