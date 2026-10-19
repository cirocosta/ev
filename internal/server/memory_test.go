package server

import (
	"bufio"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/session"
)

func newMemoryHandler(t *testing.T) (http.Handler, *memory.Store) {
	t.Helper()
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "mac")
	if err != nil {
		t.Fatal(err)
	}
	manager, err := session.NewManager(session.Deps{
		Dir:      filepath.Join(t.TempDir(), "sessions"),
		Provider: func(event.Settings) (llm.Provider, error) { return nil, os.ErrInvalid },
		Window:   func(string) int { return 100000 },
		Memory:   store,
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	return Handler(Config{
		Sessions: manager, Dir: t.TempDir(), Memory: store,
		Defaults: event.Settings{Model: "m", Permissions: event.FullAccess},
	}, true, ""), store
}

func getJSON(t *testing.T, h http.Handler, path string, v any) int {
	t.Helper()
	r := httptest.NewRequest(http.MethodGet, path, nil)
	r.Header.Set(HeaderClient, "test")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	if w.Code == http.StatusOK && v != nil {
		if err := json.NewDecoder(w.Body).Decode(v); err != nil {
			t.Fatal(err)
		}
	}
	return w.Code
}

func decodeFact(t *testing.T, w *httptest.ResponseRecorder) event.Fact {
	t.Helper()
	if w.Code != http.StatusOK {
		t.Fatalf("status %d: %s", w.Code, w.Body)
	}
	var f event.Fact
	if err := json.NewDecoder(w.Body).Decode(&f); err != nil {
		t.Fatal(err)
	}
	return f
}

// TestMemoryEndpointsEditFactsAtEveryLevel adds, pins, forgets, and
// reverts facts as a person, and lists what a session sees.
func TestMemoryEndpointsEditFactsAtEveryLevel(t *testing.T) {
	h, _ := newMemoryHandler(t)
	id := strings.Repeat("a", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	machine := decodeFact(t, post(t, h, "/v1/memory/facts", AddFactRequest{
		Draft: memory.Draft{
			Level: event.LevelMachine,
			Text:  "Docker runs rootless on this machine.",
		},
	}))
	if machine.Source.Client != "test" || machine.Source.Machine != "mac" {
		t.Fatalf("source = %+v", machine.Source)
	}
	w := post(t, h, "/v1/memory/facts", AddFactRequest{
		Draft: memory.Draft{
			Level: event.LevelMachine,
			Text:  "On this machine Docker runs rootless.",
		},
	})
	if w.Code != http.StatusConflict || !strings.Contains(w.Body.String(), CodeSimilar) {
		t.Fatalf("a near duplicate = %d %s", w.Code, w.Body)
	}
	w = post(t, h, "/v1/memory/facts", AddFactRequest{Draft: memory.Draft{
		Level: event.LevelMachine, Text: "the root password=hunter22 works",
	}})
	if w.Code != http.StatusBadRequest {
		t.Fatalf("a secret = %d %s", w.Code, w.Body)
	}
	ours := decodeFact(t, post(t, h, "/v1/memory/facts", AddFactRequest{
		Draft: memory.Draft{
			Level: event.LevelSession,
			Scope: id,
			Text:  "The user prefers short answers.",
		},
	}))
	pinned := true
	decodeFact(t, post(t, h, "/v1/memory/facts/"+machine.ID,
		ChangeFactRequest{Edit: memory.Edit{Pinned: &pinned}}))
	forgotten := true
	decodeFact(t, post(t, h, "/v1/memory/facts/"+ours.ID,
		ChangeFactRequest{Session: id, Edit: memory.Edit{Forgotten: &forgotten}}))

	var list MemoryReply
	if code := getJSON(t, h, "/v1/memory?session="+id, &list); code != http.StatusOK {
		t.Fatalf("list = %d", code)
	}
	if len(list.Facts) != 1 || !list.Facts[0].Pinned || list.Machine != "mac" || list.Seq != 2 {
		t.Fatalf("list = %+v", list)
	}
	var history FactHistory
	if code := getJSON(
		t,
		h,
		"/v1/memory/facts/"+ours.ID+"/history?session="+id,
		&history,
	); code != 200 {
		t.Fatalf("history = %d", code)
	}
	if len(history.Versions) != 2 || history.Versions[1].Change != event.ChangeForget {
		t.Fatalf("history = %+v", history.Versions)
	}
	if code := getJSON(t, h, "/v1/memory/facts/m0000000000/history", nil); code != 404 {
		t.Fatalf("history of an unknown fact = %d", code)
	}
	first := history.Versions[0].Updated
	restored := decodeFact(t, post(t, h, "/v1/memory/facts/"+ours.ID,
		ChangeFactRequest{Session: id, Revert: &first}))
	if restored.Forgotten || restored.Text != ours.Text {
		t.Fatalf("restored = %+v", restored)
	}
}

// TestMemoryWatchReplaysThenPings streams what the store holds, then a
// ping that marks the end of the replay.
func TestMemoryWatchReplaysThenPings(t *testing.T) {
	h, store := newMemoryHandler(t)
	f, err := store.Add(memory.Draft{Level: event.LevelMachine, Text: "Swap is off on this host."},
		event.FactSource{}, false)
	if err != nil {
		t.Fatal(err)
	}
	server := httptest.NewServer(h)
	defer server.Close()
	r, err := http.NewRequestWithContext(t.Context(), http.MethodGet,
		server.URL+"/v1/memory/watch?after=0", nil)
	if err != nil {
		t.Fatal(err)
	}
	r.Header.Set(HeaderClient, "test")
	response, err := http.DefaultClient.Do(r)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = response.Body.Close() }()
	lines := bufio.NewScanner(response.Body)
	var got []event.Version
	for len(got) < 2 && lines.Scan() {
		var v event.Version
		if err := json.Unmarshal(lines.Bytes(), &v); err != nil {
			t.Fatal(err)
		}
		got = append(got, v)
	}
	if len(got) != 2 || got[0].ID != f.ID || got[0].Seq != 1 || got[1].Seq != 0 {
		t.Fatalf("watched %+v", got)
	}
}

// TestAFactMovedIntoASessionIsChangedThere moves a machine fact into a
// session: later changes reach the session, not the store's tombstone.
func TestAFactMovedIntoASessionIsChangedThere(t *testing.T) {
	h, store := newMemoryHandler(t)
	id := strings.Repeat("b", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	f, err := store.Add(
		memory.Draft{Level: event.LevelMachine, Text: "The VPN drops builds at noon."},
		event.FactSource{},
		false,
	)
	if err != nil {
		t.Fatal(err)
	}
	moved := decodeFact(t, post(t, h, "/v1/memory/facts/"+f.ID, ChangeFactRequest{
		Session: id, Edit: memory.Edit{Level: event.LevelSession},
	}))
	if moved.Level != event.LevelSession || moved.Scope != id {
		t.Fatalf("moved = %+v", moved)
	}
	text := "The VPN drops builds at noon UTC."
	changed := decodeFact(t, post(t, h, "/v1/memory/facts/"+f.ID, ChangeFactRequest{
		Session: id, Edit: memory.Edit{Text: &text},
	}))
	if changed.Level != event.LevelSession || changed.Text != text {
		t.Fatalf("changed = %+v", changed)
	}
	if got, _ := store.Get(f.ID); !got.Forgotten {
		t.Fatalf("the store holds %+v", got)
	}
	w := post(t, h, "/v1/memory/facts/"+f.ID, ChangeFactRequest{Edit: memory.Edit{Text: &text}})
	if w.Code == http.StatusOK {
		t.Fatalf("a change of the tombstone = %s", w.Body)
	}
}

// TestAcceptingAProposalAppliesIt promotes a session fact to the machine
// as the person who accepted, and refuses a second decision.
func TestAcceptingAProposalAppliesIt(t *testing.T) {
	h, store := newMemoryHandler(t)
	id := strings.Repeat("c", 32)
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create = %d %s", w.Code, w.Body)
	}
	f := decodeFact(t, post(t, h, "/v1/memory/facts", AddFactRequest{
		Draft: memory.Draft{
			Level: event.LevelSession,
			Scope: id,
			Text:  "Xcode lives in /Applications/Xcode-beta.",
		},
	}))
	p, _, err := store.Propose(memory.Proposal{
		Kind: memory.ProposePromote, Fact: f.ID, Session: id,
		Level: event.LevelMachine, Text: f.Text, Reason: "about this computer",
	})
	if err != nil {
		t.Fatal(err)
	}
	var open Proposals
	if code := getJSON(
		t,
		h,
		"/v1/memory/proposals",
		&open,
	); code != 200 ||
		len(open.Proposals) != 1 {
		t.Fatalf("proposals = %d %+v", code, open)
	}
	if w := post(
		t,
		h,
		"/v1/memory/proposals/"+p.ID,
		DecideRequest{Accept: true},
	); w.Code != http.StatusOK {
		t.Fatalf("accept = %d %s", w.Code, w.Body)
	}
	got, ok := store.Get(f.ID)
	if !ok || got.Level != event.LevelMachine || got.Forgotten {
		t.Fatalf("the store holds %+v", got)
	}
	if w := post(
		t,
		h,
		"/v1/memory/proposals/"+p.ID,
		DecideRequest{},
	); w.Code != http.StatusNotFound {
		t.Fatalf("a second decision = %d", w.Code)
	}
}
