package session

import (
	"encoding/json"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

func listedCreation(t *testing.T, info Info) time.Time {
	t.Helper()
	data, err := json.Marshal(info)
	if err != nil {
		t.Fatal(err)
	}
	var listed struct {
		Created time.Time `json:"created"`
	}
	if err := json.Unmarshal(data, &listed); err != nil {
		t.Fatal(err)
	}
	return listed.Created
}

func TestListingCreationSurvivesUpdatesAndLoading(t *testing.T) {
	h := newHarness(t, say("done"))
	s := h.create(event.FullAccess)
	created := s.events[0].Time
	if got := listedCreation(t, s.Info()); !got.Equal(created) {
		t.Fatalf("created = %v, want session event time %v", got, created)
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "do work")
	await(t, sub, event.TypeTurnEnd)
	if err := s.SetMeta("a", event.MetaChange{Title: new("Renamed")}); err != nil {
		t.Fatal(err)
	}
	if got := listedCreation(t, s.Info()); !got.Equal(created) {
		t.Fatalf("created after update = %v, want %v", got, created)
	}
	sub.Close()
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: h.manager.deps.Runtime})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	for range 2 {
		infos, err := m.List()
		if err != nil || len(infos) != 1 {
			t.Fatalf("list = %+v, %v", infos, err)
		}
		if got := listedCreation(t, infos[0]); !got.Equal(created) {
			t.Fatalf("stored created = %v, want %v", got, created)
		}
	}
	loaded, err := m.Get(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	if got := listedCreation(t, loaded.Info()); !got.Equal(created) {
		t.Fatalf("reloaded created = %v, want %v", got, created)
	}
}
