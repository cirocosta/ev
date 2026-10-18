package session

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/llm"
)

// Deps are what sessions need from their server.
type Deps struct {
	// Dir holds one log file per session.
	Dir string
	// Provider returns the model provider for settings.
	Provider func(event.Settings) (llm.Provider, error)
	// Window is the model's context size in tokens.
	Window int
	// Home is the user's home directory, where AGENTS.md lookup stops.
	Home string
}

// Manager owns the sessions of a server. Sessions load from disk on first
// use and stay loaded until shutdown.
type Manager struct {
	deps *Deps

	mu       sync.Mutex
	sessions map[string]*Session
	closed   bool
}

// NewManager returns a manager for the logs in deps.Dir.
func NewManager(deps Deps) (*Manager, error) {
	if err := os.MkdirAll(deps.Dir, 0o700); err != nil {
		return nil, err
	}
	return &Manager{deps: &deps, sessions: make(map[string]*Session)}, nil
}

// Create starts a session with a client-chosen id in cwd. Creating an
// existing id returns that session, so a retried request has no effect.
// Commands of the session run with env.
func (m *Manager) Create(id, cwd string, env []string, settings event.Settings) (*Session, error) {
	if !ValidID(id) {
		return nil, errors.New("session ids are 32 lowercase hex characters")
	}
	if info, err := os.Stat(cwd); err != nil || !info.IsDir() || !filepath.IsAbs(cwd) {
		return nil, fmt.Errorf("%s is not an absolute path of a directory", cwd)
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if s, err := m.getLocked(id); !errors.Is(err, ErrNotFound) {
		return s, err
	}
	j, err := createJournal(m.path(id))
	if err != nil {
		return nil, err
	}
	s := newSession(m.deps, j, cwd, env)
	s.mu.Lock()
	defer s.mu.Unlock()
	err = s.appendLocked(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID:           id,
		Cwd:          cwd,
		Created:      time.Now(),
		Instructions: projectInstructions(cwd, m.deps.Home),
		Settings:     settings,
	}})
	if err != nil {
		_ = j.close()
		_ = os.Remove(m.path(id))
		return nil, err
	}
	m.sessions[id] = s
	return s, nil
}

// Get returns a session, loading it from disk when needed.
func (m *Manager) Get(id string) (*Session, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.getLocked(id)
}

func (m *Manager) getLocked(id string) (*Session, error) {
	if m.closed {
		return nil, ErrClosed
	}
	if s, ok := m.sessions[id]; ok {
		return s, nil
	}
	if !ValidID(id) {
		return nil, ErrNotFound
	}
	s, err := m.load(id)
	if errors.Is(err, fs.ErrNotExist) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	m.sessions[id] = s
	return s, nil
}

// load replays a log and recovers what a stop or crash left unfinished:
// the open turn ends as interrupted and queued input is discarded, since
// nobody may be watching. Commands run with the server's environment.
func (m *Manager) load(id string) (*Session, error) {
	j, events, err := openJournal(m.path(id))
	if err != nil {
		return nil, err
	}
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			_ = j.close()
			return nil, fmt.Errorf("session %s: %w", id, err)
		}
	}
	s := newSession(m.deps, j, state.Session.Cwd, os.Environ())
	s.state, s.events = state, events
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.state.Turn != "" {
		err = s.endTurnLocked(s.state.Turn, llm.Usage{}, errRestarted)
	}
	err = errors.Join(err, s.discardLocked("the server restarted before it ran"))
	if err != nil {
		_ = j.close()
		return nil, err
	}
	return s, nil
}

// Latest returns the most recently updated session in cwd.
func (m *Manager) Latest(cwd string) (*Session, error) {
	infos, err := m.List()
	if err != nil {
		return nil, err
	}
	for _, info := range infos {
		if info.Cwd == cwd && info.Status != StatusClosed {
			return m.Get(info.ID)
		}
	}
	return nil, ErrNotFound
}

// List describes all sessions, most recently updated first. Sessions that
// are not loaded are described from the start of their log.
func (m *Manager) List() ([]Info, error) {
	entries, err := os.ReadDir(m.deps.Dir)
	if err != nil {
		return nil, err
	}
	m.mu.Lock()
	loaded := make(map[string]*Session, len(m.sessions))
	for id, s := range m.sessions {
		loaded[id] = s
	}
	m.mu.Unlock()
	var infos []Info
	for _, entry := range entries {
		id, ok := strings.CutSuffix(entry.Name(), ".jsonl")
		if !ok || !ValidID(id) {
			continue
		}
		if s, ok := loaded[id]; ok {
			infos = append(infos, s.Info())
		} else if info, err := m.peek(id, entry); err == nil {
			infos = append(infos, info)
		}
	}
	slices.SortFunc(infos, func(a, b Info) int { return b.Updated.Compare(a.Updated) })
	return infos, nil
}

// peek reads the session event and the first input of a log that is not
// loaded.
func (m *Manager) peek(id string, entry fs.DirEntry) (Info, error) {
	file, err := os.Open(m.path(id))
	if err != nil {
		return Info{}, err
	}
	defer func() { _ = file.Close() }()
	info := Info{ID: id, Status: StatusIdle}
	if stat, err := entry.Info(); err == nil {
		info.Updated = stat.ModTime()
	}
	scanner := bufio.NewScanner(file)
	scanner.Buffer(nil, maxLogBytes)
	for scanner.Scan() && info.Title == "" {
		var e event.Event
		if json.Unmarshal(scanner.Bytes(), &e) != nil {
			break
		}
		switch {
		case e.Session != nil:
			info.Cwd = e.Session.Cwd
		case e.Input != nil:
			info.Title = event.Title(e.Input.Text)
		}
	}
	return info, nil
}

// Shutdown stops every loaded session.
func (m *Manager) Shutdown() error {
	m.mu.Lock()
	m.closed = true
	sessions := make([]*Session, 0, len(m.sessions))
	for _, s := range m.sessions {
		sessions = append(sessions, s)
	}
	m.mu.Unlock()
	var (
		wg   sync.WaitGroup
		mu   sync.Mutex
		errs error
	)
	for _, s := range sessions {
		wg.Go(func() {
			err := s.shutdown()
			mu.Lock()
			errs = errors.Join(errs, err)
			mu.Unlock()
		})
	}
	wg.Wait()
	return errs
}

func (m *Manager) path(id string) string {
	return filepath.Join(m.deps.Dir, id+".jsonl")
}
