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

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// Deps are what sessions need from their server.
type Deps struct {
	// Dir holds one log file per session.
	Dir string
	// Provider returns the model provider for settings.
	Provider func(event.Settings) (llm.Provider, error)
	// Window returns the context size of a model in tokens.
	Window func(model string) int
	// UserHome is the user's home directory, where the AGENTS.md lookup
	// stops.
	UserHome string
	// ConfigDir holds the user's own AGENTS.md.
	ConfigDir string
	// Subagents runs the subagent and machines tools. When nil, sessions
	// offer neither tool.
	Subagents tool.Subagents
	// Tailnet tells sessions that other machines can run their subagents.
	Tailnet bool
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

// ErrNested rejects a child of a session that is itself a child.
var ErrNested = errors.New("subagents cannot start subagents")

// Create starts a session with a client-chosen id in cwd. Creating an
// existing id returns that session, so a retried request has no effect.
// Commands of the session run with env. A non-nil parent makes the session
// a subagent of that session.
func (m *Manager) Create(
	id, cwd string,
	env []string,
	settings event.Settings,
	parent *event.Parent,
) (*Session, error) {
	if err := validCreate(id, cwd, parent); err != nil {
		return nil, err
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	if s, err := m.getLocked(id); !errors.Is(err, ErrNotFound) {
		return s, err
	}
	if err := m.checkParentLocked(parent); err != nil {
		return nil, err
	}
	j, err := createJournal(m.path(id))
	if err != nil {
		return nil, err
	}
	s := newSession(m.deps, j, cwd, env, parent)
	s.mu.Lock()
	defer s.mu.Unlock()
	err = s.appendLocked(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID:           id,
		Cwd:          cwd,
		Created:      time.Now(),
		Instructions: projectInstructions(cwd, m.deps.UserHome, m.deps.ConfigDir),
		Settings:     settings,
		Parent:       parent,
	}})
	if err != nil {
		_ = j.close()
		_ = os.Remove(m.path(id))
		return nil, err
	}
	m.sessions[id] = s
	return s, nil
}

func validCreate(id, cwd string, parent *event.Parent) error {
	if !event.ValidID(id) {
		return errors.New("session ids are 32 lowercase hex characters")
	}
	if info, err := os.Stat(cwd); err != nil || !info.IsDir() || !filepath.IsAbs(cwd) {
		return fmt.Errorf("%s is not an absolute path of a directory", cwd)
	}
	if parent != nil && (!event.ValidID(parent.Session) || parent.Call == "") {
		return errors.New(
			"a parent needs a session id of 32 lowercase hex characters and a call id",
		)
	}
	return nil
}

// checkParentLocked rejects a parent that is a child itself. Only parents
// of this manager are checked; a parent on another machine cannot be. The
// parent's log is read, not loaded, so that the check has no side effects.
func (m *Manager) checkParentLocked(parent *event.Parent) error {
	if parent == nil {
		return nil
	}
	var grandparent *event.Parent
	if s, ok := m.sessions[parent.Session]; ok {
		grandparent = s.Info().Parent
	} else if start, err := readStart(m.path(parent.Session)); err == nil {
		grandparent = start.Parent
	}
	if grandparent != nil {
		return ErrNested
	}
	return nil
}

// readStart returns the session event of a log without loading it.
func readStart(path string) (*event.Session, error) {
	file, err := os.Open(path)
	if err != nil {
		return nil, err
	}
	defer func() { _ = file.Close() }()
	scanner := bufio.NewScanner(file)
	scanner.Buffer(nil, maxLogBytes)
	if !scanner.Scan() {
		return nil, errors.Join(scanner.Err(), errors.New("the log is empty"))
	}
	var e event.Event
	if err := json.Unmarshal(scanner.Bytes(), &e); err != nil {
		return nil, err
	}
	if e.Session == nil {
		return nil, errors.New("the log does not start with a session event")
	}
	return e.Session, nil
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
	if !event.ValidID(id) {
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
	if len(events) == 0 {
		// a crash before the first event was written left an empty log.
		_ = j.close()
		_ = os.Remove(m.path(id))
		return nil, fs.ErrNotExist
	}
	var state event.State
	for _, e := range events {
		if err := state.Apply(e); err != nil {
			_ = j.close()
			return nil, fmt.Errorf("session %s: %w", id, err)
		}
	}
	s := newSession(m.deps, j, state.Session.Cwd, os.Environ(), state.Session.Parent)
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
		if !ok || !event.ValidID(id) {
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

// Loaded describes the loaded sessions, most recently updated first. It
// never opens a log.
func (m *Manager) Loaded() []Info {
	m.mu.Lock()
	sessions := make([]*Session, 0, len(m.sessions))
	for _, s := range m.sessions {
		sessions = append(sessions, s)
	}
	m.mu.Unlock()
	infos := make([]Info, 0, len(sessions))
	for _, s := range sessions {
		infos = append(infos, s.Info())
	}
	slices.SortFunc(infos, func(a, b Info) int { return b.Updated.Compare(a.Updated) })
	return infos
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
			info.Parent = e.Session.Parent
		case e.Input != nil:
			info.Title = event.Title(e.Input.Text)
		}
	}
	if closed(file) {
		info.Status = StatusClosed
	}
	return info, nil
}

// closed reports whether the last event of a log closed its session.
func closed(file *os.File) bool {
	stat, err := file.Stat()
	if err != nil {
		return false
	}
	const tail = 512
	buffer := make([]byte, min(stat.Size(), tail))
	if _, err := file.ReadAt(buffer, stat.Size()-int64(len(buffer))); err != nil {
		return false
	}
	lines := strings.Split(strings.TrimSpace(string(buffer)), "\n")
	var last event.Event
	return json.Unmarshal([]byte(lines[len(lines)-1]), &last) == nil && last.Type == event.TypeClose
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
