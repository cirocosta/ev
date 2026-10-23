package session

import (
	"bytes"
	"crypto/sha256"
	"encoding/hex"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestAsideIndependentRetryAndClose(t *testing.T) {
	dir := t.TempDir()
	m, err := NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source, target := event.NewID(), event.NewID()
	cwd := t.TempDir()
	data := pngOf(t, 12, 10)
	attachment, err := describe(data)
	if err != nil {
		t.Fatal(err)
	}
	sum := sha256.Sum256(data)
	attachment.Ref = hex.EncodeToString(sum[:])
	if err := stageForkBlob(m.blobDir(source), attachment.Ref, data); err != nil {
		t.Fatal(err)
	}
	events := []event.Event{
		{
			Seq:     1,
			Type:    event.TypeSession,
			Session: &event.Session{ID: source, Cwd: cwd, Instructions: "frozen reference"},
		},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:  3,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{
					Role:        llm.User,
					Text:        "reference",
					Attachments: []llm.Attachment{attachment},
				},
			},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	model := &fake{steps: []step{say("first"), say("second")}}
	m.deps.Runtime = native(model, 100000)
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "question"}
	s, err := m.Aside(t.Context(), source, target, 3, input)
	if err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	sub := subscribe(t, s)
	sub.Replay = nil
	if s.Info().Aside == nil {
		t.Fatal("missing aside metadata")
	}
	if err := os.RemoveAll(cwd); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(m.path(source)); err != nil {
		t.Fatal(err)
	}
	if err := os.RemoveAll(m.blobDir(source)); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Aside(t.Context(), source, target, 3, input); err != nil {
		t.Fatal(err)
	}
	changed := input
	changed.Text = "different"
	if _, err := m.Aside(t.Context(), source, target, 3, changed); err == nil {
		t.Fatal("accepted conflicting retry")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err = NewManager(Deps{Dir: dir, Runtime: native(model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	s, err = m.Aside(t.Context(), source, target, 3, input)
	if err != nil {
		t.Fatal(err)
	}
	sub = subscribe(t, s)
	sub.Replay = nil
	submit(t, s, "a", event.Queue, "follow up")
	await(t, sub, event.TypeTurnEnd)
	for i := 0; i < 2; i++ {
		if len(model.request(i).Tools) != 0 {
			t.Fatal("tools offered")
		}
	}
	captured, err := model.request(1).Blob(attachment.Ref)
	if err != nil || !bytes.Equal(captured, data) {
		t.Fatal("aside lost independent attachment")
	}
	if !strings.Contains(model.request(1).Instructions, "frozen reference") {
		t.Fatal("aside lost frozen instructions")
	}
	if err := s.CloseAside("a"); err != nil {
		t.Fatal(err)
	}
	if s.Info().Archive == nil || !s.Info().Archive.Complete {
		t.Fatal("not archived")
	}
	if err := s.Submit(
		"a",
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "late"},
	); err == nil {
		t.Fatal("accepted input after close")
	}
}

func TestAsideCloseRunningSurvivesRestart(t *testing.T) {
	dir := t.TempDir()
	started, release := make(chan struct{}), make(chan struct{})
	model := &fake{steps: []step{hold("partial", started, release)}}
	m, err := NewManager(Deps{Dir: dir, Runtime: native(model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	source, target := event.NewID(), event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "context"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	s, err := m.Aside(
		t.Context(),
		source,
		target,
		3,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "first"},
	)
	if err != nil {
		t.Fatal(err)
	}
	<-started
	s.Claim("owner")
	if err := s.CloseAside("stranger"); err != ErrNotController {
		t.Fatalf("unauthorized close: %v", err)
	}
	if err := s.Submit(
		"owner",
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "queued"},
	); err != nil {
		t.Fatal(err)
	}
	if err := s.CloseAside("owner"); err != nil {
		t.Fatal(err)
	}
	if s.Info().Status == StatusClosed {
		t.Fatal("close cancelled active answer")
	}
	s.Claim("stranger")
	if s.Info().Controller != "owner" {
		t.Fatal("closing aside was taken over")
	}
	if err := s.Configure("owner", event.Change{Model: "other"}); err == nil {
		t.Fatal("closing aside accepted settings")
	}
	if err := s.Interrupt("stranger", s.Info().Turn); err != ErrNotController {
		t.Fatalf("unauthorized interrupt: %v", err)
	}
	if _, err := s.ReadFile("AGENTS.md"); err == nil {
		t.Fatal("aside read filesystem")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err = NewManager(Deps{Dir: dir, Runtime: native(model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	s, err = m.Get(target)
	if err != nil {
		t.Fatal(err)
	}
	if s.Info().Archive == nil || !s.Info().Archive.Complete ||
		s.Info().Ended.Status != event.Interrupted {
		t.Fatalf("restart lost close: %+v", s.Info())
	}
	if len(model.requests) != 1 {
		t.Fatal("queued input executed")
	}
}

func TestAsideRejectsModelToolCalls(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir()})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source := event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "context"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	model := &fake{steps: []step{call("shell", `{"command":"touch /tmp/never-aside"}`)}}
	m.deps.Runtime = native(model, 100000)
	s, err := m.Aside(
		t.Context(),
		source,
		event.NewID(),
		3,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "question"},
	)
	if err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	if s.Info().Ended.Status != event.Failed {
		t.Fatalf("model tools accepted: %+v", s.Info())
	}
	if len(model.request(0).Tools) != 0 || s.tools != nil {
		t.Fatal("aside constructed tools")
	}
}

func TestAsideStartupFinalizesAcceptedClose(t *testing.T) {
	dir := t.TempDir()
	id := event.NewID()
	events := []event.Event{
		{
			Seq:  1,
			Type: event.TypeSession,
			Session: &event.Session{
				ID:    id,
				Fork:  &event.Fork{Session: event.NewID(), Seq: 3},
				Aside: &event.Aside{Policy: sideInstructions, RequestHash: "hash"},
			},
		},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "interrupted"}},
		{Seq: 3, Type: event.TypeAsideClose},
	}
	for i := range events {
		events[i].Time = time.Now()
	}
	if err := writeForkLog(filepath.Join(dir, id+".jsonl"), events); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(Deps{Dir: dir})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	m.mu.Lock()
	s := m.sessions[id]
	m.mu.Unlock()
	if s == nil || s.Info().Archive == nil || !s.Info().Archive.Complete {
		t.Fatal("accepted close waited for a reader after restart")
	}
}

func TestAsideConcurrentCreation(t *testing.T) {
	model := &fake{steps: []step{say("once")}}
	m, err := NewManager(Deps{Dir: t.TempDir(), Runtime: native(model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source, target := event.NewID(), event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "context"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "question"}
	results := make(chan error, 8)
	for range 8 {
		go func() { _, err := m.Aside(t.Context(), source, target, 3, input); results <- err }()
	}
	for range 8 {
		if err := <-results; err != nil {
			t.Fatal(err)
		}
	}
	s, err := m.Get(target)
	if err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	model.mu.Lock()
	count := len(model.requests)
	model.mu.Unlock()
	if count != 1 {
		t.Fatalf("creation replayed provider work %d times", count)
	}
}

func TestAsideCloseFinishesAnswerAndRejectsExternalRuntime(t *testing.T) {
	started, release := make(chan struct{}), make(chan struct{})
	model := &fake{steps: []step{hold("complete answer", started, release)}}
	factory := func(settings event.Settings) (agent.Runtime, error) {
		if settings.Provider == "external" {
			return noSideRuntime{}, nil
		}
		return agent.Native{Provider: model}, nil
	}
	m, err := NewManager(Deps{Dir: t.TempDir(), Runtime: factory})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source, target := event.NewID(), event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "context"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	s, err := m.Aside(
		t.Context(),
		source,
		target,
		3,
		event.Input{ID: event.NewID(), Mode: event.Queue, Text: "question"},
	)
	if err != nil {
		t.Fatal(err)
	}
	<-started
	if err := s.Configure("a", event.Change{Provider: "external"}); err == nil {
		t.Fatal("aside switched to a tool-capable runtime")
	}
	if err := s.CloseAside("a"); err != nil {
		t.Fatal(err)
	}
	close(release)
	s.turns.Wait()
	if info := s.Info(); info.Archive == nil || !info.Archive.Complete ||
		info.Ended.Status != event.Done {
		t.Fatalf("close did not preserve answer: %+v", info)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.Messages) == 0 ||
		s.state.Messages[len(s.state.Messages)-1].Text != "complete answer" {
		t.Fatal("closing lost final answer")
	}
}

func TestAsidePublishedInputRecoveryNeverResubmits(t *testing.T) {
	dir := t.TempDir()
	model := &fake{steps: []step{say("completed before fixture rewind")}}
	m, err := NewManager(Deps{Dir: dir, Runtime: native(model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	source, target := event.NewID(), event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{Seq: 2, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:     3,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "context"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	input := event.Input{ID: event.NewID(), Mode: event.Queue, Text: "first input"}
	s, err := m.Aside(t.Context(), source, target, 3, input)
	if err != nil {
		t.Fatal(err)
	}
	s.turns.Wait()
	s.mu.Lock()
	var published []event.Event
	for i, e := range s.events {
		if e.Input != nil && e.Input.ID == input.ID {
			published = append(published, s.events[:i+1]...)
			break
		}
	}
	s.mu.Unlock()
	if len(published) == 0 {
		t.Fatal("first input was not journaled")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	// replay the exact publication boundary, before any provider work began.
	if err := os.Remove(m.path(target)); err != nil {
		t.Fatal(err)
	}
	if err := writeForkLog(m.path(target), published); err != nil {
		t.Fatal(err)
	}
	if err := os.Remove(m.path(source)); err != nil {
		t.Fatal(err)
	}
	m, err = NewManager(Deps{Dir: dir, Runtime: native(model, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	s, err = m.Aside(t.Context(), source, target, 3, input)
	if err != nil {
		t.Fatal(err)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.Queue()) != 0 || s.events[len(s.events)-1].Type != event.TypeDiscard {
		t.Fatal("unstarted input was not visibly discarded")
	}
	model.mu.Lock()
	defer model.mu.Unlock()
	if len(model.requests) != 1 {
		t.Fatal("creation retry replayed uncertain provider work")
	}
}

func TestAsideRejectsInheritedInputIdentityBeforePublication(t *testing.T) {
	m, err := NewManager(Deps{Dir: t.TempDir(), Runtime: native(&fake{}, 100000)})
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = m.Shutdown() }()
	source, target, inputID := event.NewID(), event.NewID(), event.NewID()
	events := []event.Event{
		{Seq: 1, Type: event.TypeSession, Session: &event.Session{ID: source, Cwd: t.TempDir()}},
		{
			Seq:   2,
			Type:  event.TypeInput,
			Input: &event.Input{ID: inputID, Mode: event.Queue, Text: "source input"},
		},
		{Seq: 3, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
		{
			Seq:  4,
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.User, Text: "source input"},
				Input:   inputID,
			},
		},
		{
			Seq:     5,
			Type:    event.TypeMessage,
			Message: &event.Message{Message: llm.Message{Role: llm.Assistant, Text: "context"}},
		},
	}
	if err := writeForkLog(m.path(source), events); err != nil {
		t.Fatal(err)
	}
	if _, err := m.Aside(
		t.Context(),
		source,
		target,
		5,
		event.Input{ID: inputID, Mode: event.Queue, Text: "aside"},
	); err == nil {
		t.Fatal("accepted inherited input identity")
	}
	if _, err := os.Stat(m.path(target)); !os.IsNotExist(err) {
		t.Fatal("invalid first input left a published session")
	}
}

func TestAsideUsesRuntimeAtCapturedBoundary(t *testing.T) {
	for _, tc := range []struct {
		name     string
		original string
		boundary string
		allowed  bool
	}{
		{name: "external switched to native", original: "external", boundary: "native", allowed: true},
		{name: "native switched to external", original: "native", boundary: "external"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			model := &fake{steps: []step{say("answer")}}
			factory := func(settings event.Settings) (agent.Runtime, error) {
				if settings.Provider == "external" {
					return noSideRuntime{}, nil
				}
				return agent.Native{Provider: model}, nil
			}
			m, err := NewManager(Deps{Dir: t.TempDir(), Runtime: factory})
			if err != nil {
				t.Fatal(err)
			}
			defer func() { _ = m.Shutdown() }()
			source, target := event.NewID(), event.NewID()
			events := []event.Event{
				{
					Seq: 1, Type: event.TypeSession,
					Session: &event.Session{
						ID: source, Cwd: t.TempDir(),
						Settings: event.Settings{Provider: tc.original},
					},
				},
				{Seq: 2, Type: event.TypeSettings, Settings: &event.Change{Provider: tc.boundary}},
				{Seq: 3, Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: "old"}},
				{
					Seq:  4,
					Type: event.TypeMessage,
					Message: &event.Message{
						Message: llm.Message{Role: llm.Assistant, Text: "context"},
					},
				},
				{Seq: 5, Type: event.TypeSettings, Settings: &event.Change{Provider: tc.original}},
			}
			if err := writeForkLog(m.path(source), events); err != nil {
				t.Fatal(err)
			}
			s, err := m.Aside(t.Context(), source, target, 4,
				event.Input{ID: event.NewID(), Mode: event.Queue, Text: "question"})
			if !tc.allowed {
				if err == nil {
					t.Error("accepted external runtime at captured boundary")
				}
				if _, statErr := os.Stat(m.path(target)); !os.IsNotExist(statErr) {
					t.Errorf("rejected runtime left a published target log: %v", statErr)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			s.turns.Wait()
			if s.Info().Ended.Status != event.Done {
				t.Fatalf("aside did not use boundary runtime: %+v", s.Info())
			}
			s.mu.Lock()
			defer s.mu.Unlock()
			if s.state.Session.Settings.Provider != tc.boundary ||
				s.events[0].Session.Settings.Provider != tc.original ||
				s.events[1].Type != event.TypeSettings || s.events[1].Settings.Provider != tc.boundary {
				t.Fatal("aside rewrote historical settings")
			}
		})
	}
}
