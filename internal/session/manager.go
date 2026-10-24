package session

import (
	"cmp"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/skill"
	"github.com/cirocosta/ev/internal/tool"
)

// Deps are what sessions need from their server.
type Deps struct {
	Build string
	// Machine is this server's stable discovery name; Sessions resolves explicit peers.
	Machine  string
	Sessions tool.SessionTransport
	manager  *Manager
	// Projects owns managed Git resources; nil disables project creation.
	Projects *project.Provisioner
	// ProjectSettings is read once for each new managed creation.
	ProjectSettings string
	work            *workGate
	// listing counts the changes that may alter what List returns.
	listing *atomic.Uint64
	// Dir holds one log file per session.
	Dir string
	// Runtime returns what runs the turns of a session with settings:
	// ev's own loop with a model provider, or an external agent.
	Runtime func(event.Settings) (agent.Runtime, error)
	// UserHome is the user's home directory, where the AGENTS.md lookup
	// stops.
	UserHome string
	// ConfigDir holds user instructions and MCP configuration.
	ConfigDir string
	// MCPGetenv resolves HTTP credentials on the execution host, never
	// from a client's session environment. Nil uses the host environment.
	MCPGetenv func(string) string
	// Subagents runs the subagent and machines tools. When nil, sessions
	// offer neither tool.
	Subagents tool.AsyncSubagents
	// Tailnet reports whether other machines can run subagents; nil when
	// they cannot.
	Tailnet func() bool
	// Annotations asks the model to link claims to the shell runs behind
	// them and records the links of each answer as marks.
	Annotations bool
	// Memory keeps the machine and project facts; nil turns memory off,
	// so that sessions offer no memory tool and see no facts.
	Memory *memory.Store
	// BugReportWake schedules committed reports; nil omits the tool.
	BugReportWake func(string)
	// Decide evaluates explicit model questions; nil omits the tool.
	Decide tool.Decider
	// AuditGoal judges each chunk of a goal's work; nil refuses goals.
	AuditGoal GoalAuditor
	// AuditAvailable checks dynamic decisions availability before taking the session lock.
	// Nil uses AuditGoal alone.
	AuditAvailable func() bool
	// Changed, when set, hears of each event that changes what a session
	// asks of its reader, by session id and event type. It is called with
	// the session locked, so it must only take note and return.
	Changed func(session, kind string)
}

// Manager owns the sessions of a server. Sessions load from disk on first
// use and stay loaded until shutdown.
type Manager struct {
	bugSources     sync.Map
	bugIndexMu     sync.Mutex
	bugIndexed     bool
	companionLocks sync.Map
	companions     sync.Map
	deps           *Deps
	// started is when the manager started; recovery writes after it.
	started time.Time
	cache   activityCache
	peeks   peekCache

	mu        sync.Mutex
	sessions  map[string]*Session
	pending   map[string]*projectAttempt
	archiving map[string]*deletion
	deleting  map[string]*deletion
	forking   map[string]*forkAttempt
	// forkSources keeps a source from deletion while a fork copies it.
	forkSources  map[string]*forkAttempt
	archiveEpoch uint64
	closed       bool
}

// NewManager returns a manager for the logs in deps.Dir.
func NewManager(deps Deps) (*Manager, error) {
	if err := os.MkdirAll(deps.Dir, 0o700); err != nil {
		return nil, err
	}
	sweepForkStages(deps.Dir)
	deps.work = &workGate{}
	deps.listing = &atomic.Uint64{}
	m := &Manager{
		deps:        &deps,
		started:     time.Now(),
		sessions:    make(map[string]*Session),
		pending:     make(map[string]*projectAttempt),
		forking:     make(map[string]*forkAttempt),
		forkSources: make(map[string]*forkAttempt),
		deleting:    make(map[string]*deletion),
		archiving:   make(map[string]*deletion),
	}
	m.deps.manager = m
	if err := m.recoverClosingAsides(); err != nil {
		_ = m.Shutdown()
		return nil, err
	}
	return m, nil
}

// SupportsGoals reports whether sessions can accept goals.
func (m *Manager) SupportsGoals() bool {
	return m != nil && m.deps.auditAvailable()
}

// touch notes a change that may alter what List returns. Callers make
// the change visible first, so that a listing made before the change
// carries an older version.
func (d *Deps) touch() {
	if d != nil && d.listing != nil {
		d.listing.Add(1)
	}
}

// ListVersion changes whenever what List returns may change: a session
// that loads, starts, changes, gains or loses a watcher, or goes away,
// or a log that is not loaded changes through the manager. A listing
// made after reading a version is current while the version holds. Logs
// that other programs write in Dir are not seen.
func (m *Manager) ListVersion() uint64 {
	return m.deps.listing.Load()
}

// ErrInvalid matches a create request that cannot succeed as given.
// Other create failures, such as a disk error, may clear on their own.
var ErrInvalid = errors.New("invalid session request")

// invalid is a refusal of a request as given.
type invalid struct{ error }

func (invalid) Is(target error) bool { return target == ErrInvalid }

// ErrNested rejects a child of a session that is itself a child.
var ErrNested error = invalid{errors.New("subagents cannot start subagents")}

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
	return m.create(id, cwd, env, settings, &event.Session{Parent: parent})
}

// CreateRun starts a session for a run of a routine of the user, which
// it names.
func (m *Manager) CreateRun(
	id, cwd string,
	env []string,
	settings event.Settings,
	run *event.RoutineRun,
) (*Session, error) {
	return m.create(id, cwd, env, settings, &event.Session{Routine: run})
}

// create starts a session with the links of links.
func (m *Manager) create(
	id, cwd string,
	env []string,
	settings event.Settings,
	links *event.Session,
) (*Session, error) {
	m.mu.Lock()
	epoch := m.archiveEpoch
	m.mu.Unlock()
	parent := links.Parent
	if err := validCreate(id, cwd, parent); err != nil {
		return nil, invalid{err}
	}
	m.awaitDeletion(id)
	if parent != nil {
		m.awaitDeletion(parent.Session)
	}
	// creating an existing session returns it: a managed one, such as a
	// subagent observed again after a restart, loads through its gate.
	if s, found, err := m.existingManaged(id); found {
		return matchGeneral(s, links.General, err)
	}
	discovery, instructions, sources, catalog, err := m.creationDiscovery(cwd)
	if err != nil {
		return nil, err
	}

	m.mu.Lock()
	defer m.mu.Unlock()
	if s, found, err := m.existingLocked(id); found {
		return matchGeneral(s, links.General, err)
	}

	if epoch != m.archiveEpoch {
		return nil, invalid{errors.New("workspace cleanup raced session creation; retry")}
	}
	if err := m.checkDeletingLocked(id, cwd, parent, discovery); err != nil {
		return nil, err
	}
	if err := m.checkParentLocked(parent); err != nil {
		return nil, err
	}
	s, err := m.initializeSession(
		id,
		cwd,
		env,
		settings,
		links,
		discovery,
		instructions,
		sources,
		catalog,
	)
	if err != nil {
		return nil, err
	}
	m.sessions[id] = s
	m.deps.touch()
	return s, nil
}

// initializeSession writes a new journal without publishing the session.
func (m *Manager) initializeSession(
	id, cwd string,
	env []string,
	settings event.Settings,
	links *event.Session,
	discovery *event.DiscoveryContext,
	instructions string,
	sources []event.InstructionSource,
	catalog []skill.Skill,
) (*Session, error) {
	parent := links.Parent
	j, err := createJournal(m.path(id))
	if err != nil {
		return nil, err
	}
	projectKey := ""
	if discovery != nil {
		projectKey = discovery.Repository
	}
	s := newSession(m.deps, j, cwd, env, parent, projectKey)
	s.blobs = newBlobs(m.blobDir(id))
	s.mu.Lock()
	defer s.mu.Unlock()
	err = s.appendLocked(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID:                 id,
		Cwd:                cwd,
		Instructions:       instructions,
		InstructionSources: sources,
		Skills:             catalog,
		Settings:           settings,
		Parent:             parent,
		Routine:            links.Routine,
		General:            links.General,
		Discovery:          discovery,
	}})
	if err != nil {
		_ = j.close()
		_ = os.Remove(m.path(id))
		return nil, err
	}
	return s, nil
}

// existingLocked finds a loaded or stored plain session named id.
func (m *Manager) existingLocked(id string) (*Session, bool, error) {
	s, err := m.getLocked(id)
	if errors.Is(err, ErrNotFound) {
		return nil, false, nil
	}
	if s != nil && s.Info().Workspace != nil {
		return nil, true, errManagedRequest
	}
	return s, true, err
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
	if !event.ValidID(id) {
		return nil, ErrNotFound
	}
	for {
		// a deletion that starts after the wait ends as not found too.
		m.awaitDeletion(id)
		s, err := m.get(id)
		if !errors.Is(err, errDeleting) {
			return s, err
		}
	}
}

func (m *Manager) get(id string) (*Session, error) {
	m.mu.Lock()
	if m.closed {
		m.mu.Unlock()
		return nil, ErrClosed
	}
	if m.forking[id] != nil {
		m.mu.Unlock()
		return nil, ErrProvisioning
	}
	if m.pending[id] != nil {
		m.mu.Unlock()
		return nil, ErrProvisioning
	}
	s := m.sessions[id]
	m.mu.Unlock()
	// a broken workspace refuses new work (Submit, Goal) but leaves the
	// session readable, interruptible, and closable.
	if s != nil {
		return s, nil
	}
	managed, err := m.isManaged(id)
	if err != nil {
		return nil, err
	}
	if managed {
		return m.resumeManaged(id)
	}
	m.mu.Lock()
	defer m.mu.Unlock()
	return m.getLocked(id)
}

func (m *Manager) getLocked(id string) (*Session, error) {
	if m.closed {
		return nil, ErrClosed
	}
	if m.forking[id] != nil {
		return nil, ErrProvisioning
	}
	if m.pending[id] != nil {
		return nil, ErrProvisioning
	}
	if m.deleting[id] != nil {
		return nil, errDeleting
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
	m.deps.touch()
	return s, nil
}

// load replays a log and recovers what a stop or crash left unfinished:
// the open turn ends as interrupted and queued input is discarded, since
// nobody may be watching. Commands run with the server's environment.
func (m *Manager) load(id string, recoverState ...bool) (*Session, error) {
	// opening and recovering write to the log, even when loading fails.
	defer m.deps.touch()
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
	if err := ordinaryLoadedState(state); err != nil {
		_ = j.close()
		return nil, err
	}
	s := newSession(
		m.deps,
		j,
		state.Session.Cwd,
		os.Environ(),
		state.Session.Parent,
		"",
		state.Session.Aside != nil,
	)
	s.blobs = newBlobs(m.blobDir(id))
	s.state, s.events = state, events
	if err := s.recoverLoaded(recoverState); err != nil {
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
	m.forget(ids, loaded)
	return ids, loaded, nil
}

// forget drops what the caches hold of logs that are gone or loaded,
// whose listings no longer come from the file.
func (m *Manager) forget(ids []string, loaded map[string]*Session) {
	stored := make(map[string]bool, len(ids))
	for _, id := range ids {
		if _, ok := loaded[id]; !ok {
			stored[id] = true
		}
	}
	m.peeks.mu.Lock()
	maps.DeleteFunc(m.peeks.logs, func(id string, _ peeked) bool { return !stored[id] })
	m.peeks.mu.Unlock()
	m.cache.mu.Lock()
	maps.DeleteFunc(m.cache.logs, func(id string, _ cachedLog) bool { return !stored[id] })
	m.cache.mu.Unlock()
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

// FactsOf are a loaded session's own facts and its project.
type FactsOf struct {
	ID      string
	Project string
	Facts   []event.Fact
}

// LoadedFacts returns the facts of each loaded session that holds any
// and runs no turn, in no order. It never opens a log.
func (m *Manager) LoadedFacts() []FactsOf {
	m.mu.Lock()
	sessions := slices.Collect(maps.Values(m.sessions))
	m.mu.Unlock()
	var out []FactsOf
	for _, s := range sessions {
		s.mu.Lock()
		facts, idle := s.state.SessionFacts(), s.state.Turn == "" && s.state.Session.Aside == nil
		id := s.state.Session.ID
		s.mu.Unlock()
		if len(facts) > 0 && idle {
			out = append(out, FactsOf{ID: id, Project: s.project, Facts: facts})
		}
	}
	return out
}

// Describe summarizes one session without loading it: from memory when
// it is loaded, or else from the start and end of its log.
func (m *Manager) Describe(id string) (Info, error) {
	if !event.ValidID(id) {
		return Info{}, ErrNotFound
	}
	m.mu.Lock()
	s, ok := m.sessions[id]
	m.mu.Unlock()
	if ok {
		return s.Info(), nil
	}
	info, err := m.peek(id)
	if errors.Is(err, fs.ErrNotExist) {
		return Info{}, ErrNotFound
	}
	return info, err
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

// Shutdown stops every loaded session.
func (m *Manager) Shutdown() error {
	m.mu.Lock()
	m.closed = true
	forks := make(map[*forkAttempt]bool)
	for _, a := range m.forking {
		forks[a] = true
		a.cancel()
	}
	attempts := slices.Collect(maps.Values(m.pending))
	for _, a := range attempts {
		a.cancel()
	}
	deletions := slices.Collect(maps.Values(m.deleting))
	deletions = append(deletions, slices.Collect(maps.Values(m.archiving))...)
	m.mu.Unlock()
	for a := range forks {
		<-a.done
	}
	for _, a := range attempts {
		<-a.done
	}
	for _, d := range deletions {
		<-d.done
	}
	m.mu.Lock()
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
	m.closeCompanions()
	return errs
}

func (m *Manager) path(id string) string {
	return filepath.Join(m.deps.Dir, id+".jsonl")
}

// blobDir holds the attachments of a session, next to its log.
func (m *Manager) blobDir(id string) string {
	return filepath.Join(m.deps.Dir, id+".blobs")
}

func (m *Manager) creationDiscovery(
	cwd string,
) (*event.DiscoveryContext, string, []event.InstructionSource, []skill.Skill, error) {
	discovery, err := m.cwdDiscovery(cwd)
	if err != nil {
		return nil, "", nil, nil, err
	}
	var instructions string
	var sources []event.InstructionSource
	var catalog []skill.Skill
	var warnings []string
	if discovery != nil {
		instructions, sources = managedInstructionSources(discovery.Root, m.deps.ConfigDir)
		catalog, warnings = skill.DiscoverManaged(discovery.Root, m.deps.ConfigDir)
	} else {
		instructions, sources = readInstructionSources(
			instructionPaths(cwd, m.deps.UserHome, m.deps.ConfigDir),
		)
		catalog, warnings = skill.Discover(cwd, m.deps.UserHome, m.deps.ConfigDir)
	}
	for _, warning := range warnings {
		instructions += "\nSkill discovery warning (skipped): " + warning
	}

	return discovery, instructions, sources, catalog, nil
}

func (s *Session) recoverLoaded(recoverState []bool) error {
	if len(recoverState) > 0 && !recoverState[0] {
		return nil
	}
	return s.recoverRuntimeState()
}

func ordinaryLoadedState(state event.State) error {
	if state.Session.Companion != nil {
		return ErrNotFound
	}
	if state.Delete != nil {
		return ErrClosed
	}
	if !state.Runnable() {
		return ErrProvisioning
	}
	if state.Session.Workspace != nil || state.Session.Discovery != nil {
		return errors.New(
			"managed sessions must be recovered through the managed runtime gate",
		)
	}
	return nil
}
