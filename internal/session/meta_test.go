package session

import (
	"os"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// any client may rename a session without taking control, and even after
// it closed; the listing shows the person's title and keeps its order.
func TestSetMetaNeedsNoControl(t *testing.T) {
	h := newHarness(t, say("hi"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "fix the parser")
	await(t, sub, event.TypeTurnEnd)
	if err := s.Close("a"); err != nil {
		t.Fatal(err)
	}
	before := s.Info()
	change := event.MetaChange{
		Title: new("  Parser   tabs "), Description: new(" Accept tabs. "), Client: "x",
	}
	if err := s.SetMeta("b", change); err != nil {
		t.Fatal(err)
	}
	info := s.Info()
	if info.Controller != "a" || info.Title != "Parser tabs" || info.Meta == nil ||
		info.Meta.Title.Client != "b" || info.Meta.Description.Text != "Accept tabs." ||
		!info.Updated.Equal(before.Updated) || info.Status != StatusClosed {
		t.Fatalf("info = %+v, meta %+v", info, info.Meta)
	}
	// the same values again record nothing.
	if err := s.SetMeta("b", event.MetaChange{Title: new("Parser tabs")}); err != nil {
		t.Fatal(err)
	}
	if n := countType(s, event.TypeMeta); n != 1 {
		t.Fatalf("%d meta events", n)
	}
	// an empty title clears it back to the first input's.
	if err := s.SetMeta("c", event.MetaChange{Title: new("")}); err != nil {
		t.Fatal(err)
	}
	if info := s.Info(); info.Title != "fix the parser" || info.Meta.Title != nil ||
		info.Meta.Description == nil {
		t.Fatalf("after clearing: %+v %+v", info, info.Meta)
	}
}

func TestSetMetaChecksItsInput(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	for _, change := range []event.MetaChange{
		{},
		{Title: new(strings.Repeat("x", 81))},
		{Description: new(strings.Repeat("x", 601))},
	} {
		if err := s.SetMeta("a", change); err == nil {
			t.Errorf("accepted %+v", change)
		}
	}
	if n := countType(s, event.TypeMeta); n != 0 {
		t.Fatalf("%d meta events", n)
	}
}

// a log that is not loaded is listed with its edits, and an edit after
// the end does not hide that the session closed.
func TestListReadsMetaOfStoredSessions(t *testing.T) {
	h := newHarness(t, say("hi"))
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "list me")
	await(t, sub, event.TypeTurnEnd)
	if err := s.Close("a"); err != nil {
		t.Fatal(err)
	}
	updated := s.Info().Updated
	for _, change := range []event.MetaChange{
		{Title: new("Old"), Description: new("What it is for.")},
		{Title: new("Listed")},
	} {
		if err := s.SetMeta("b", change); err != nil {
			t.Fatal(err)
		}
	}
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	for range 2 { // the second listing comes from the cache
		infos, err := other.manager.List()
		if err != nil || len(infos) != 1 {
			t.Fatalf("list = %+v, %v", infos, err)
		}
		info := infos[0]
		if info.Title != "Listed" || info.Status != StatusClosed || info.Meta == nil ||
			info.Meta.Description.Text != "What it is for." || !info.Updated.Equal(updated) {
			t.Fatalf("info = %+v, meta %+v", info, info.Meta)
		}
	}
}

// a line that does not decode is stepped over, as loading steps over it.
func TestReadTailStepsOverABadLine(t *testing.T) {
	log := `{"seq":1,"time":"2026-10-19T10:00:00Z","type":"close"}` + "\n" +
		`{"seq":2,"ti` + "\n" +
		`{"seq":3,"time":"2026-10-19T10:01:00Z","type":"meta","meta":{"title":"T"}}` + "\n"
	tail, err := readTail(strings.NewReader(log))
	if err != nil || tail.last.Type != event.TypeClose || tail.meta.Title == nil {
		t.Fatalf("tail = %+v, %v", tail, err)
	}
}

// the caches of stored logs drop a log once it is removed or loaded.
func TestCachesForgetLogsThatAreGoneOrLoaded(t *testing.T) {
	h := newHarness(t)
	kept, removed := h.create(event.FullAccess), h.create(event.FullAccess)
	other := newHarness(t)
	other.manager.deps.Dir = h.manager.deps.Dir
	if infos, err := other.manager.List(); err != nil || len(infos) != 2 {
		t.Fatalf("list = %+v, %v", infos, err)
	}
	if n := len(other.manager.peeks.logs); n != 2 {
		t.Fatalf("%d cached peeks", n)
	}
	if err := os.Remove(h.manager.path(removed.Info().ID)); err != nil {
		t.Fatal(err)
	}
	// release the original writer before loading the same log elsewhere.
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	if _, err := other.manager.Get(kept.Info().ID); err != nil {
		t.Fatal(err)
	}
	if _, err := other.manager.List(); err != nil {
		t.Fatal(err)
	}
	if n := len(other.manager.peeks.logs); n != 0 {
		t.Fatalf("%d cached peeks after a removal and a load", n)
	}
}
