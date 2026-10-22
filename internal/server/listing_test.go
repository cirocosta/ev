package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

// TestListMatchesAFreshListingAfterEveryChange changes sessions and
// results in every way a listing shows, and after each change compares
// the listing a polled server answers with one a new server makes.
func TestListMatchesAFreshListingAfterEveryChange(t *testing.T) {
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(t.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: &script{}, Window: 100000}, nil
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	results := routine.NewStore(t.TempDir())
	config := Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "script", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
		Results:  results,
		Audits:   true,
	}
	h := Handler(config, true, "")
	web := httptest.NewServer(h)
	t.Cleanup(web.Close)
	listed := func() []session.Info {
		t.Helper()
		var infos []session.Info
		if err := json.Unmarshal(listWith(h, "").Body.Bytes(), &infos); err != nil {
			t.Fatal(err)
		}
		return infos
	}
	check := func(step string) {
		t.Helper()
		polled := listWith(h, "")
		fresh := listWith(Handler(config, true, ""), "")
		if polled.Body.String() != fresh.Body.String() {
			t.Fatalf("after %s the listing is stale:\npolled %s\nfresh  %s",
				step, polled.Body, fresh.Body)
		}
		if again := listWith(h, polled.Header().Get("ETag")); again.Code != http.StatusNotModified {
			t.Fatalf("after %s the listing changed by itself: %d", step, again.Code)
		}
	}
	check("start")

	id := strings.Repeat("c", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	check("create")
	child := strings.Repeat("d", 32)
	create := CreateRequest{ID: child, Parent: &event.Parent{Session: id, Call: "c1"}}
	if w := post(t, h, "/v1/sessions", create); w.Code != http.StatusOK {
		t.Fatalf("create child = %d %s", w.Code, w.Body)
	}
	check("child")
	if w := post(t, h, "/v1/sessions/"+id+"/claim", struct{}{}); w.Code != http.StatusOK {
		t.Fatalf("claim = %d %s", w.Code, w.Body)
	}
	check("claim")

	stream, cancel := watchEvents(t, web.URL+"/v1/sessions/"+id+"/events")
	waitFor(t, "a watcher", func() bool { return listed()[1].Watchers == 1 })
	check("watch")
	input := event.Input{ID: event.NewID(), Text: "hello", Mode: event.Queue}
	if w := post(t, h, "/v1/sessions/"+id+"/input", input); w.Code != http.StatusOK {
		t.Fatalf("input = %d %s", w.Code, w.Body)
	}
	waitFor(t, "the turn to end", func() bool { return listed()[0].Ended != nil })
	check("turn")
	cancel()
	<-stream
	waitFor(t, "no watcher", func() bool { return listed()[0].Watchers == 0 })
	check("unwatch")

	meta := event.MetaChange{Title: new("Renamed")}
	if w := post(t, h, "/v1/sessions/"+id+"/meta", meta); w.Code != http.StatusOK {
		t.Fatalf("meta = %d %s", w.Code, w.Body)
	}
	check("rename")
	put := func(r routine.Result) {
		t.Helper()
		r.Target, r.Time = id, time.Now()
		if err := results.Put(context.Background(), r); err != nil {
			t.Fatal(err)
		}
	}
	put(
		routine.Result{
			Routine: routine.LabelName,
			Marker:  "1",
			Data:    json.RawMessage(`{"title":"a label"}`),
		},
	)
	check("label")
	turn := listed()[0].Ended.Turn
	put(routine.Result{Routine: routine.JevName, Marker: turn, Error: "jev is down"})
	check("jev")

	for _, s := range []string{child, id} {
		if w := post(t, h, "/v1/sessions/"+s+"/close", struct{}{}); w.Code != http.StatusOK {
			t.Fatalf("close = %d %s", w.Code, w.Body)
		}
		check("close")
	}
	if w := post(t, h, "/v1/sessions/"+child+"/delete", DeleteRequest{}); w.Code != http.StatusOK {
		t.Fatalf("delete = %d %s", w.Code, w.Body)
	}
	check("delete")
}

// watchEvents streams url until cancel is called; the channel closes when the
// stream ends.
func watchEvents(t *testing.T, url string) (<-chan struct{}, context.CancelFunc) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	request, err := http.NewRequestWithContext(ctx, http.MethodGet, url, nil)
	if err != nil {
		t.Fatal(err)
	}
	request.Header.Set(HeaderClient, "test")
	response, err := http.DefaultClient.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	done := make(chan struct{})
	go func() {
		defer close(done)
		defer func() { _ = response.Body.Close() }()
		buf := make([]byte, 4096)
		for {
			if _, err := response.Body.Read(buf); err != nil {
				return
			}
		}
	}()
	return done, cancel
}

// waitFor waits until ok holds.
func waitFor(t *testing.T, what string, ok func() bool) {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for !ok() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

// TestListingIsRemadeWhenDue reuses an answer only for its key, and only
// until the time it gave or the longest reuse.
func TestListingIsRemadeWhenDue(t *testing.T) {
	var l listing
	made := 0
	start := time.Now()
	due := start.Add(10 * time.Second)
	list := func(time.Time) ([]session.Info, time.Time, error) {
		made++
		return nil, due, nil
	}
	for _, c := range []struct {
		key  listingKey
		at   time.Time
		made int
	}{
		{listingKey{sessions: 1, results: 1}, start, 1},
		{listingKey{sessions: 1, results: 1}, start.Add(time.Second), 1},
		{listingKey{sessions: 2, results: 1}, start.Add(time.Second), 2},
		{listingKey{sessions: 2, results: 2}, start.Add(time.Second), 3},
		{listingKey{sessions: 2, results: 2}, due, 4},
	} {
		if _, err := l.get(c.key, c.at, list); err != nil {
			t.Fatal(err)
		}
		if made != c.made {
			t.Fatalf("%+v at %s: made %d times, want %d", c.key, c.at.Sub(start), made, c.made)
		}
	}
	due = time.Time{}
	if _, err := l.get(listingKey{sessions: 3, results: 3}, start, list); err != nil {
		t.Fatal(err)
	}
	if _, err := l.get(
		listingKey{sessions: 3, results: 3},
		start.Add(listingAge),
		list,
	); err != nil {
		t.Fatal(err)
	}
	if made != 6 {
		t.Fatalf("a listing without a due time was reused past %s", listingAge)
	}
}

// TestAuditsAreDueWhenJevStopsChecking says when a turn that waits for
// its verdict stops showing Jev checking it.
func TestAuditsAreDueWhenJevStopsChecking(t *testing.T) {
	h := &handler{config: Config{Results: routine.NewStore(t.TempDir()), Audits: true}}
	now := time.Now()
	ended := now.Add(-time.Minute)
	infos := []session.Info{
		{
			ID: strings.Repeat("a", 32), Status: session.StatusIdle,
			Ended: &session.Ended{Turn: "t1", Time: ended, Status: event.Done},
		},
		{
			ID: strings.Repeat("b", 32), Status: session.StatusIdle,
			Ended: &session.Ended{Turn: "t2", Time: now.Add(-time.Hour), Status: event.Done},
		},
	}
	due := h.audits(infos, now)
	if infos[0].Jev == nil || infos[0].Jev.Verdict != event.VerdictChecking || infos[1].Jev != nil {
		t.Fatalf("verdicts = %+v %+v", infos[0].Jev, infos[1].Jev)
	}
	if !due.Equal(ended.Add(checkingFor)) {
		t.Fatalf("due = %s, want %s", due, ended.Add(checkingFor))
	}
	if again := h.audits(infos, due); infos[0].Jev == nil || !again.Equal(due) {
		t.Fatalf("at its due time: %+v, due again %s", infos[0].Jev, again)
	}
	if h.audits(infos, due.Add(time.Nanosecond)); infos[0].Jev != nil {
		t.Fatalf("still checking after it was due: %+v", infos[0].Jev)
	}
}
