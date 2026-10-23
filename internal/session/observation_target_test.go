package session

import (
	"context"
	"os"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestObservationDiscoveryDoesNotLoadOrRecoverHistory(t *testing.T) {
	h := newHarness(t)
	root := h.create(event.FullAccess)
	id := root.Info().ID
	companionSource(t, root, "queued source must not be recovered by discovery")
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	path := h.manager.path(id)
	before, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(Deps{Dir: h.manager.deps.Dir})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	if marker, err := manager.ObservationMarker(id); err != nil || marker == "" {
		t.Fatalf("pending source: %q, %v", marker, err)
	}
	manager.mu.Lock()
	loaded := len(manager.sessions)
	manager.mu.Unlock()
	if loaded != 0 {
		t.Fatal("target discovery loaded historical sessions")
	}
	after, err := os.ReadFile(path)
	if err != nil || string(after) != string(before) {
		t.Fatalf("target discovery rewrote history: %v", err)
	}
}

func TestObservationMarkersDrainBacklogWithoutSelfTriggering(t *testing.T) {
	h := newHarness(t)
	root := h.create(event.FullAccess)
	id := root.Info().ID
	for range 90 {
		companionSource(t, root, "recorded source")
	}
	provider := &fake{steps: []step{companionReply, companionReply, companionReply}}
	previous := ""
	for range 3 {
		marker, err := h.manager.ObservationMarker(id)
		if err != nil || marker == "" || marker == previous {
			t.Fatalf("backlog stranded at %q after %q: %v", marker, previous, err)
		}
		previous = marker
		if _, err := h.manager.Observe(context.Background(), id, provider); err != nil {
			t.Fatal(err)
		}
	}
	if marker, err := h.manager.ObservationMarker(id); err != nil || marker != "" {
		t.Fatalf("own observations scheduled more work: %q, %v", marker, err)
	}
}

func TestRecordedAsideCannotBecomeObservationTarget(t *testing.T) {
	info := Info{ID: event.NewID(), SourceSeq: 3, Aside: &event.Aside{Policy: "fixed"}}
	if marker := observationInfoMarker(info); marker != "" {
		t.Fatalf("recorded aside scheduled observation: %q", marker)
	}
}

func TestRecordedAsideRejectsDirectObservation(t *testing.T) {
	s := &Session{state: event.State{Session: event.Session{Aside: &event.Aside{Policy: "fixed"}}}}
	if err := s.observationAvailable(); err == nil {
		t.Fatal("recorded aside accepted live observer")
	}
}
