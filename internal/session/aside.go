package session

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// Aside creates a recorded conversation with immutable reference context.
func (m *Manager) Aside(
	ctx context.Context,
	source, target string,
	seq uint64,
	input event.Input,
) (*Session, error) {
	if !validForkRequest(source, target, seq) || !event.ValidID(input.ID) ||
		input.Mode != event.Queue ||
		strings.TrimSpace(input.Text) == "" ||
		len(input.Text) > 16<<10 ||
		!utf8.ValidString(input.Text) ||
		input.Review != nil ||
		input.Voice != nil ||
		input.Resume != "" ||
		len(input.Attachments) != 0 {
		return nil, invalid{
			errors.New(
				"aside requires a recorded boundary and a plain first question of 1 to 16384 UTF-8 bytes",
			),
		}
	}
	data, _ := json.Marshal(struct {
		Source string
		Seq    uint64
		Input  event.Input
	}{source, seq, input})
	sum := sha256.Sum256(data)
	hash := hex.EncodeToString(sum[:])
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	a := &forkAttempt{done: make(chan struct{}), cancel: cancel}
	if err := m.reserveFork(ctx, a, source, target); err != nil {
		return nil, err
	}
	defer func() {
		m.mu.Lock()
		delete(m.forking, target)
		delete(m.forkSources, source)
		close(a.done)
		m.mu.Unlock()
	}()
	existing, found, err := m.existingAside(target, hash)
	if found || err != nil {
		return existing, err
	}

	events, err := m.prepareAside(source, target, seq, input, hash)
	if err != nil {
		return nil, err
	}
	if err := m.publishFork(ctx, source, target, events); err != nil {
		return nil, err
	}
	s, err := m.load(target, false)
	if err != nil {
		return nil, err
	}
	m.mu.Lock()
	m.sessions[target] = s
	m.mu.Unlock()
	s.mu.Lock()
	s.startTurnLocked()
	s.mu.Unlock()
	return s, nil
}

func (m *Manager) checkAsideRuntime(settings event.Settings) error {
	if m.deps.Runtime == nil {
		return errors.New("configure a native provider before creating an aside")
	}
	runtime, err := m.deps.Runtime(settings)
	if err != nil {
		return err
	}
	if _, ok := runtime.(agent.SideQuestioner); !ok {
		return errors.New("asides require a native provider; select a native model")
	}
	return nil
}

func (s *Session) runAside(
	ctx context.Context,
	runtime agent.Runtime,
	info event.Session,
	id string,
) (llm.Usage, error) {
	questioner, ok := runtime.(agent.SideQuestioner)
	if !ok {
		return llm.Usage{}, errors.New("asides require a native provider; select a native model")
	}
	ctx, cancel := context.WithTimeout(ctx, sideTimeout)
	defer cancel()
	host := &turn{s: s, id: id, settings: &info.Settings}
	request := llm.Request{
		Session:      info.ID,
		CacheKey:     info.CacheKey,
		Messages:     host.Conversation(),
		Blob:         s.blobs.get,
		Instructions: info.Instructions + "\n\n" + info.Aside.Policy,
	}
	if err := s.capturePrompt(id, info.Settings)(
		agent.PromptCapture{
			Prompt:  event.Prompt{Instructions: request.Instructions, Scope: "system"},
			Request: &request,
		},
	); err != nil {
		return llm.Usage{}, err
	}
	var response llm.Response
	var err error
	if streamer, ok := runtime.(interface {
		RecordedAside(context.Context, llm.Request, llm.Stream) (llm.Response, error)
	}); ok {
		response, err = streamer.RecordedAside(ctx, request, host)
	} else {
		response, err = questioner.SideQuestion(ctx, request)
	}
	if err != nil {
		return response.Usage, fmt.Errorf(
			"aside answer failed: %w; ask a narrower question or create an aside from a shorter context",
			err,
		)
	}
	return response.Usage, host.Record(event.Message{Message: response.Message})
}

// CloseAside accepts irreversible close intent without cancelling the answer.
func (s *Session) CloseAside(client string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Session.Aside == nil {
		return errors.New("session is not an aside")
	}
	if err := s.recoverJournalLocked(client); err != nil {
		return err
	}
	if !s.state.AsideClosing {
		if err := s.actionLocked(client); err != nil {
			return err
		}
		if err := s.endLocked(event.Event{Type: event.TypeAsideClose}); err != nil {
			return err
		}
	}
	if err := s.discardLocked("aside is closing"); err != nil {
		return err
	}
	return s.finishAsideLocked()
}

func (s *Session) finishAsideLocked() error {
	if !s.state.AsideClosing || s.state.Turn != "" {
		return nil
	}
	if !s.state.Closed {
		if err := s.endLocked(event.Event{Type: event.TypeClose}); err != nil {
			return err
		}
	}
	if s.state.Archive != nil && s.state.Archive.Complete {
		return nil
	}
	return s.endLocked(
		event.Event{Type: event.TypeArchive, Archive: &event.Archive{Complete: true}},
	)
}

func (m *Manager) prepareAside(
	source, target string,
	seq uint64,
	input event.Input,
	hash string,
) ([]event.Event, error) {
	sourceEvents, err := m.forkCapture(source)
	if err != nil {
		return nil, err
	}
	for _, e := range sourceEvents {
		if e.Type == event.TypeDelete {
			return nil, ErrClosed
		}
	}
	events, err := event.ForkEvents(sourceEvents, target, seq)
	if err != nil {
		return nil, invalid{err}
	}
	h := events[0].Session
	h.Aside = &event.Aside{
		PolicyVersion: 1,
		Policy:        sideInstructions,
		RequestHash:   hash,
		DisplayCwd:    h.Cwd,
	}
	h.Cwd = ""
	h.Discovery = nil
	h.Workspace = nil
	h.Skills = nil
	h.General = false
	events = append(
		events,
		event.Event{
			Seq:   uint64(len(events) + 1),
			Time:  time.Now(),
			Type:  event.TypeInput,
			Input: &input,
		},
	)
	settings, err := validateAsideLog(events)
	if err != nil {
		return nil, invalid{err}
	}
	if err := m.checkAsideRuntime(settings); err != nil {
		return nil, err
	}
	return events, nil
}

// validateasidelog keeps rejected first inputs out of the publication fence.
func validateAsideLog(events []event.Event) (event.Settings, error) {
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			return event.Settings{}, err
		}
	}
	return state.Session.Settings, nil
}

func (m *Manager) existingAside(target, hash string) (*Session, bool, error) {
	existing, err := m.forkCapture(target)
	if errors.Is(err, os.ErrNotExist) {
		return nil, false, nil
	}
	if err != nil {
		return nil, true, err
	}
	if len(existing) == 0 || existing[0].Session == nil || existing[0].Session.Aside == nil ||
		existing[0].Session.Aside.RequestHash != hash {
		return nil, true, invalid{errors.New("target belongs to a different request")}
	}
	s, err := m.forkLoad(target)
	return s, true, err
}

// recoverclosingasides finishes accepted intent without waiting for a reader.
func (m *Manager) recoverClosingAsides() error {
	ids, _, err := m.scan()
	if err != nil {
		return err
	}
	for _, id := range ids {
		if err := m.recoverClosingAside(id); err != nil {
			return err
		}
	}
	return nil
}

func (m *Manager) recoverClosingAside(id string) error {
	header, err := readInitial(m.path(id))
	if err != nil {
		return nil
	}
	// ordinary histories stay lazy; an unreadable header needs the full check.
	if header.Type == event.TypeSession && header.Session != nil && header.Session.Aside == nil {
		return nil
	}
	info, err := m.peek(id)
	if err != nil || !info.AsideClosing || (info.Archive != nil && info.Archive.Complete) {
		return nil
	}
	_, err = m.Get(id)
	return err
}
