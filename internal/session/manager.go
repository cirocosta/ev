package session

import (
	"bufio"
	"bytes"
	"cmp"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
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
	// Tailnet reports whether other machines can run subagents; nil when
	// they cannot.
	Tailnet func() bool
	// Annotations asks the model to link claims to the shell runs behind
	// them and records the links of each answer as marks.
	Annotations bool
}

// Manager owns the sessions of a server. Sessions load from disk on first
// use and stay loaded until shutdown.
type Manager struct {
	deps *Deps
	// started is when the manager started; recovery writes after it.
	started time.Time
	cache   activityCache

	mu       sync.Mutex
	sessions map[string]*Session
	closed   bool
}

// NewManager returns a manager for the logs in deps.Dir.
func NewManager(deps Deps) (*Manager, error) {
	if err := os.MkdirAll(deps.Dir, 0o700); err != nil {
		return nil, err
	}
	return &Manager{
		deps:     &deps,
		started:  time.Now(),
		sessions: make(map[string]*Session),
	}, nil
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
	return parent.Check()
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
	} else if info, err := m.peek(parent.Session); err == nil {
		grandparent = info.Parent
	}
	if grandparent != nil {
		return ErrNested
	}
	return nil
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
	ids, loaded, err := m.scan()
	if err != nil {
		return nil, err
	}
	var infos []Info
	for _, id := range ids {
		if s, ok := loaded[id]; ok {
			infos = append(infos, s.Info())
		} else if info, err := m.peek(id); err == nil {
			infos = append(infos, info)
		}
	}
	slices.SortFunc(infos, func(a, b Info) int {
		return cmp.Or(b.Updated.Compare(a.Updated), strings.Compare(a.ID, b.ID))
	})
	return infos, nil
}

// scan returns log ids and the loaded sessions.
func (m *Manager) scan() ([]string, map[string]*Session, error) {
	entries, err := os.ReadDir(m.deps.Dir)
	if err != nil {
		return nil, nil, err
	}
	m.mu.Lock()
	loaded := maps.Clone(m.sessions)
	m.mu.Unlock()
	var ids []string
	for _, entry := range entries {
		id, ok := strings.CutSuffix(entry.Name(), ".jsonl")
		if ok && event.ValidID(id) {
			ids = append(ids, id)
		}
	}
	return ids, loaded, nil
}

// Loaded describes the loaded sessions, in no order. It never opens a
// log.
func (m *Manager) Loaded() []Info {
	m.mu.Lock()
	sessions := slices.Collect(maps.Values(m.sessions))
	m.mu.Unlock()
	infos := make([]Info, 0, len(sessions))
	for _, s := range sessions {
		infos = append(infos, s.Info())
	}
	return infos
}

// LoadedShells returns the shell processes of each loaded session, by
// session id. It never opens a log.
func (m *Manager) LoadedShells() map[string][]shell.Info {
	m.mu.Lock()
	sessions := maps.Clone(m.sessions)
	m.mu.Unlock()
	shells := make(map[string][]shell.Info, len(sessions))
	for id, s := range sessions {
		if list := s.shells.List(); len(list) > 0 {
			shells[id] = list
		}
	}
	return shells
}

// peek reads the session event and the first input of a log that is not
// loaded.
func (m *Manager) peek(id string) (Info, error) {
	file, err := os.Open(m.path(id))
	if err != nil {
		return Info{}, err
	}
	defer func() { _ = file.Close() }()
	info := Info{ID: id, Status: StatusIdle}
	last, err := lastEvent(file)
	if err != nil {
		return Info{}, err
	}
	// the last event's time, as a loaded session reports: the file's
	// time moves when nothing happened, and reordered listings.
	info.Updated = last.Time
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
			info.Model, info.Effort = e.Session.Settings.Model, e.Session.Settings.Effort
		case e.Input != nil:
			info.Title = event.Title(e.Input.Text)
		}
	}
	switch {
	case last.Type == event.TypeClose:
		info.Status = StatusClosed
	case last.TurnEnd != nil:
		info.Ended = ended(last.TurnEnd, last.Time)
	}
	return info, nil
}

// lastEvent reads the last complete event of a log from its end, in
// growing chunks, since one event may be long; a torn last line, from a
// crash, is skipped as loading skips it.
func lastEvent(file *os.File) (event.Event, error) {
	stat, err := file.Stat()
	if err != nil {
		return event.Event{}, err
	}
	size := stat.Size()
	for chunk := int64(4 << 10); ; chunk *= 4 {
		start := max(size-chunk, 0)
		buffer := make([]byte, size-start)
		if _, err := file.ReadAt(buffer, start); err != nil {
			return event.Event{}, err
		}
		if e, ok := lastIn(buffer, start > 0); ok {
			return e, nil
		}
		if start == 0 {
			return event.Event{}, errors.New("the log holds no event")
		}
	}
}

// lastIn finds the last event in a chunk of a log; the first line of a
// chunk that starts mid-file may be cut, so it is never read.
func lastIn(chunk []byte, cut bool) (event.Event, bool) {
	lines := bytes.Split(bytes.TrimRight(chunk, "\n"), []byte("\n"))
	if cut {
		lines = lines[1:]
	}
	for i := len(lines) - 1; i >= 0; i-- {
		var e event.Event
		if json.Unmarshal(lines[i], &e) == nil && !e.Time.IsZero() {
			return e, true
		}
	}
	return event.Event{}, false
}

// Shutdown stops every loaded session.
func (m *Manager) Shutdown() error {
	m.mu.Lock()
	m.closed = true
	sessions := slices.Collect(maps.Values(m.sessions))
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
