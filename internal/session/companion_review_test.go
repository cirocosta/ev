package session

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestCompanionAcceptsNativeReplyWithoutOpaqueReplay(t *testing.T) {
	h := newHarness(t)
	root := h.create(event.FullAccess)
	companionSource(t, root, "recorded source")
	provider := &fake{
		steps: []step{
			func(ctx context.Context, request llm.Request, stream llm.Stream) (llm.Response, error) {
				response, err := companionReply(ctx, request, stream)
				response.Message.Replay = &llm.Replay{
					Provider: "codex-output",
					Model:    "gpt-6-luna",
					Items: []json.RawMessage{
						json.RawMessage(
							`{"type":"reasoning","encrypted_content":"opaque provider state"}`,
						),
					},
				}
				return response, err
			},
		},
	}
	label, err := h.manager.Observe(context.Background(), root.Info().ID, provider)
	if err != nil || label == nil {
		t.Fatalf("rejected a native tool-free reply carrying provider metadata: %+v %v", label, err)
	}
	journal, err := h.manager.liveCompanion(root.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	exchange := journal.state.CompanionExchanges[0]
	if exchange.Reply.Replay != nil {
		t.Fatal("opaque provider data entered the canonical companion conversation")
	}
	if exchange.Model != provider.Model() {
		t.Fatal("companion exchange lost model provenance")
	}
}

func TestCompanionJournalBeyondProvisioningLimit(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	p, err := h.manager.openCompanion(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = p.close() }()
	for i := 0; i < 80; i++ {
		if err := p.append(
			event.Event{
				Type:              event.TypeCompanionBoundary,
				CompanionBoundary: &event.CompanionBoundary{Grounding: strings.Repeat("x", 16000)},
			},
		); err != nil {
			t.Fatalf("boundary %d: %v", i, err)
		}
	}
	if p.journal.size <= maxProvisioningBytes {
		t.Fatal("did not cross provisioning limit")
	}
}

func TestObservationDoesNotReplaceOperationalTail(t *testing.T) {
	now := time.Now()
	end, _ := encode(
		event.Event{
			Type:    event.TypeTurnEnd,
			Time:    now,
			TurnEnd: &event.TurnEnd{Status: event.Failed},
		},
	)
	observation, _ := encode(
		event.Event{
			Type:        event.TypeObservation,
			Time:        now.Add(time.Second),
			Observation: &event.Observation{},
		},
	)
	tail, err := readTail(strings.NewReader(string(end) + string(observation)))
	if err != nil {
		t.Fatal(err)
	}
	if tail.last.Type != event.TypeTurnEnd || !tail.last.Time.Equal(now) || !tail.observation {
		t.Fatalf("tail: %+v", tail)
	}
}

func TestCompanionFullRejectsBeforeProvider(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	companionSource(t, s, "source")
	p, err := h.manager.liveCompanion(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	p.journal.size = maxLogBytes - 1
	_, err = h.manager.ObserveWith(context.Background(), s.Info().ID, func() (llm.Provider, error) {
		t.Fatal("provider charged for full journal")
		return nil, nil
	})
	if !errors.Is(err, errLogFull) {
		t.Fatalf("expected full: %v", err)
	}
}

func TestCompanionOperationalInfoRestartParity(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	s.mu.Lock()
	turn := event.NewID()
	for _, e := range []event.Event{
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}},
		{Type: event.TypeTurnEnd, TurnEnd: &event.TurnEnd{ID: turn, Status: event.Failed, Error: "recorded failure"}},
	} {
		if err := s.appendLocked(e); err != nil {
			s.mu.Unlock()
			t.Fatal(err)
		}
	}
	s.mu.Unlock()
	before := s.Info()
	if _, err := h.manager.Observe(
		context.Background(),
		before.ID,
		&fake{steps: []step{companionReply}},
	); err != nil {
		t.Fatal(err)
	}
	loaded := s.Info()
	peeked, err := h.manager.describe(before.ID)
	if err != nil {
		t.Fatal(err)
	}
	if !loaded.Updated.Equal(before.Updated) || !peeked.Updated.Equal(before.Updated) ||
		!sameCompanionEnd(loaded.Ended, peeked.Ended) ||
		peeked.Label == nil {
		t.Fatalf("operational parity: before=%+v loaded=%+v peeked=%+v", before, loaded, peeked)
	}
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	manager, err := NewManager(Deps{Dir: h.manager.deps.Dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	infos, err := manager.List()
	if err != nil || len(infos) != 1 {
		t.Fatalf("list: %+v %v", infos, err)
	}
	if !infos[0].Updated.Equal(before.Updated) ||
		!sameCompanionEnd(infos[0].Ended, before.Ended) ||
		infos[0].Label == nil {
		t.Fatalf("restart parity: %+v", infos[0])
	}
}

func sameCompanionEnd(a, b *Ended) bool {
	return a != nil && b != nil && a.Turn == b.Turn && a.Status == b.Status && a.Error == b.Error &&
		a.Time.Equal(b.Time)
}
