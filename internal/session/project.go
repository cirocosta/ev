package session

import (
	"bufio"
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"io"
	"os"
	"path/filepath"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/skill"
)

// ProjectRequest preserves raw override presence and the displayed target.
// Environment is intentionally excluded from persisted request identity.
type ProjectRequest struct {
	Empty        bool           `json:"empty,omitzero"`
	ID           string         `json:"id"`
	Alias        string         `json:"alias"`
	Base         *string        `json:"base,omitzero"`
	EndpointHash string         `json:"endpoint_hash"`
	Repository   string         `json:"repository"`
	Settings     event.Settings `json:"settings"`
}

// provisionTimeout bounds one creation attempt, fetch and checkout
// included; clients wait as long for its result.
const provisionTimeout = 10 * time.Minute

type projectAttempt struct {
	request ProjectRequest
	cancel  context.CancelFunc
	done    chan struct{}
	session *Session
	err     error
}

// CreateProject provisions synchronously outside all session/manager locks.
// The originating context owns cancellation; duplicates only cancel their wait.
func (m *Manager) CreateProject(
	ctx context.Context,
	request ProjectRequest,
	env []string,
	progress ...chan<- string,
) (*Session, error) {
	if request.Base != nil {
		base := *request.Base
		request.Base = &base
	}
	if request.Empty &&
		(request.Alias != "" || request.Repository != "" || request.EndpointHash != "" || (request.Base != nil && *request.Base != "")) {
		return nil, errors.New("empty workspace cannot include a Git target")
	}
	if !event.ValidID(request.ID) {
		return nil, errors.New("invalid project session id")
	}
	if m.deps.Projects == nil {
		return nil, errors.New("managed projects are not configured on this server")
	}
	m.mu.Lock()
	if m.closed {
		m.mu.Unlock()
		return nil, ErrClosed
	}
	if s := m.sessions[request.ID]; s != nil {
		m.mu.Unlock()
		return existingProject(s, request)
	}
	if a := m.pending[request.ID]; a != nil {
		m.mu.Unlock()
		return awaitProject(ctx, a, request)
	}
	ctx, cancel := context.WithTimeout(ctx, provisionTimeout)
	a := &projectAttempt{request: request, cancel: cancel, done: make(chan struct{})}
	m.pending[request.ID] = a
	m.mu.Unlock()
	s, err := m.provision(ctx, request, env, progress)
	cancel()
	m.mu.Lock()
	a.session, a.err = s, err
	delete(m.pending, request.ID)
	close(a.done)
	m.mu.Unlock()
	return s, err
}

func requestHash(request ProjectRequest) string {
	data, _ := json.Marshal(request)
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}

func (m *Manager) projectJournal(request ProjectRequest) (*pendingJournal, error) {
	p, err := recoverPending(m.path(request.ID))
	if err == nil && len(p.events) == 0 {
		return m.initializeProject(p, request)
	}

	if err == nil {
		w := p.state.Session.Workspace
		if w == nil || w.RequestHash != requestHash(request) {
			_ = p.close()
			return nil, errors.New("session id belongs to a different request")
		}
		return p, nil
	}
	if !os.IsNotExist(err) {
		return nil, err
	}
	return m.newProjectJournal(request)
}

func (m *Manager) newProjectJournal(request ProjectRequest) (*pendingJournal, error) {
	p, err := createPending(m.path(request.ID))
	if err != nil {
		return nil, err
	}
	return m.initializeProject(p, request)
}

func (m *Manager) initializeProject(
	p *pendingJournal,
	request ProjectRequest,
) (result *pendingJournal, err error) {
	defer func() {
		if err != nil {
			_ = p.close()
		}
	}()

	if request.Empty {
		return m.initializeEmpty(p, request)
	}
	return m.initializeGit(p, request)
}

func (m *Manager) initializeGit(
	p *pendingJournal,
	request ProjectRequest,
) (*pendingJournal, error) {
	catalog, err := project.Load(m.deps.ProjectSettings)
	if err != nil {
		return nil, err
	}
	d, ok := catalog[request.Alias]
	if !ok {
		return nil, errors.New("unknown project; check server settings")
	}
	if request.Base != nil {
		d.BaseBranch = *request.Base
	}
	if err := d.Validate(request.Alias); err != nil {
		return nil, err
	}
	if request.EndpointHash != d.EndpointHash() || request.Repository != d.Identity() {
		return nil, errors.New("project target changed; refresh the catalog and confirm the target")
	}
	path, err := m.deps.Projects.Path(request.ID)
	if err != nil {
		return nil, err
	}

	err = p.append(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID:       request.ID,
		Cwd:      path,
		Settings: request.Settings,
		Workspace: &event.WorkspaceIntent{
			Materialization: "git-copy-v1",
			Alias:           request.Alias,
			Endpoint:        d.Repository,
			EndpointHash:    d.EndpointHash(),
			Repository:      d.Identity(),
			RequestHash:     requestHash(request),
			BaseRef:         "refs/heads/" + d.BaseBranch,
			ID:              request.ID,
			Path:            path,
			Branch:          "ev/task/" + request.ID,
		},
	}})
	if err != nil {
		_ = p.close()
		return nil, err
	}
	return p, nil
}

func (m *Manager) provision(
	ctx context.Context,
	request ProjectRequest,
	env []string,
	progress []chan<- string,
) (*Session, error) {
	p, err := m.projectJournal(request)
	if err != nil {
		return nil, err
	}
	defer func() { _ = p.close() }()
	if p.state.Session.Workspace.Materialization != "git-copy-v1" &&
		p.state.Session.Workspace.Materialization != "empty-v1" {
		return nil, errors.New(
			"unsupported managed workspace layout; preserve data and inspect with a compatible binary",
		)
	}
	if !p.state.Runnable() {
		if err = m.provisionPending(ctx, p, progress); err != nil {
			return nil, errors.Join(err, p.recordFailure())
		}
	}
	if err = ctx.Err(); err != nil {
		return nil, err
	}
	w := p.state.Session.Workspace
	if err = m.deps.Projects.Verify(w, p.state.Workspace.RecipeKey); err != nil {
		return nil, err
	}
	return m.publishManaged(p, env)
}

func (m *Manager) provisionPending(
	ctx context.Context,
	p *pendingJournal,
	progress []chan<- string,
) error {
	w := p.state.Session.Workspace
	if w.Materialization == "empty-v1" {
		notifyProject(progress, "creating empty managed workspace")
		if err := m.deps.Projects.Checkout(ctx, w, "", ""); err != nil {
			return err
		}
		return m.recordWorkspaceReady(ctx, p)
	}
	notifyProject(progress, "resolved project "+w.Alias+" repository "+w.Repository)
	if p.state.Workspace.Commit == "" {
		notifyProject(progress, "fetching and pinning base "+w.BaseRef)
		commit, err := m.deps.Projects.Select(ctx, w)
		if err != nil {
			return err
		}
		if err = p.append(
			event.Event{
				Type: event.TypeWorkspaceBase,
				WorkspaceBase: &event.WorkspaceBase{
					Commit:    commit,
					RecipeKey: project.RecipeKey(w, commit),
				},
			},
		); err != nil {
			return err
		}
	}
	notifyProject(progress, "materializing independent git workspace at "+p.state.Workspace.Commit)
	if err := m.deps.Projects.Checkout(
		ctx,
		w,
		p.state.Workspace.Commit,
		p.state.Workspace.RecipeKey,
	); err != nil {
		return err
	}
	notifyProject(progress, "workspace published; discovering instructions and recording readiness")
	return m.recordWorkspaceReady(ctx, p)
}

func (m *Manager) recordWorkspaceReady(ctx context.Context, p *pendingJournal) error {
	w := p.state.Session.Workspace
	instructions := managedInstructions(w.Path, m.deps.ConfigDir)
	catalog, warnings := skill.DiscoverManaged(w.Path, m.deps.ConfigDir)
	for _, warning := range warnings {
		instructions += "\nSkill discovery warning (skipped): " + warning
	}
	if err := ctx.Err(); err != nil {
		return err
	}
	return p.append(
		event.Event{
			Type: event.TypeWorkspaceReady,
			WorkspaceReady: &event.WorkspaceReady{
				ID:           w.ID,
				Path:         w.Path,
				Branch:       w.Branch,
				Commit:       p.state.Workspace.Commit,
				Instructions: instructions,
				Skills:       catalog,
			},
		},
	)
}

func (s *Session) verifyWorkspace() error {
	s.mu.Lock()
	info := s.state.Session
	selected := s.state.Workspace
	s.mu.Unlock()
	if info.Workspace == nil && info.Discovery == nil {
		return nil
	}
	_, err := verifyManagedBinding(s.deps, info, selected)
	return err
}

// cwdDiscovery resolves authority from the owner's event log, never from the
// caller or current catalog. This also covers /new without another worktree.
func (m *Manager) cwdDiscovery(cwd string) (*event.DiscoveryContext, error) {
	if m.deps.Projects == nil {
		return nil, nil
	}
	id, root, err := m.deps.Projects.Boundary(cwd)
	if err != nil || id == "" {
		return nil, err
	}
	info, err := m.Describe(id)
	if err != nil || info.Workspace == nil || info.Provisioning == nil ||
		!info.Provisioning.Ready ||
		info.Workspace.Path != root {
		return nil, errors.New("cwd has no recorded ready managed owner; retry project creation")
	}
	if err := m.deps.Projects.Verify(info.Workspace, info.Provisioning.RecipeKey); err != nil {
		return nil, err
	}
	materialization := ""
	if info.Workspace.Materialization == "empty-v1" {
		materialization = "empty-v1"
	}
	return &event.DiscoveryContext{
		Materialization: materialization,
		Owner:           id,
		Root:            root,
		Repository:      info.Workspace.Repository,
	}, nil
}

func (m *Manager) isManaged(id string) (bool, error) {
	e, err := readInitial(m.path(id))
	if os.IsNotExist(err) {
		return false, ErrNotFound
	}
	if err != nil {
		return false, err
	}

	return e.Session != nil && (e.Session.Workspace != nil || e.Session.Discovery != nil), nil
}

// errManagedRequest refuses to create a project's own session again.
var errManagedRequest = errors.New("session id belongs to a managed project request")

// existingManaged finds the stored managed session id names, if any.
func (m *Manager) existingManaged(id string) (*Session, bool, error) {
	managed, err := m.isManaged(id)
	if errors.Is(err, ErrNotFound) || err == nil && !managed {
		return nil, false, nil
	}
	if err != nil {
		return nil, true, err
	}
	s, err := m.resumeManaged(id)
	if err == nil && s.Info().Workspace != nil {
		return nil, true, errManagedRequest
	}
	return s, true, err
}

func (m *Manager) resumeManaged(id string) (*Session, error) {
	m.mu.Lock()
	if m.closed {
		m.mu.Unlock()
		return nil, ErrClosed
	}
	if m.pending[id] != nil {
		m.mu.Unlock()
		return nil, ErrProvisioning
	}
	if s := m.sessions[id]; s != nil {
		m.mu.Unlock()
		return s, nil
	}
	a := &projectAttempt{cancel: func() {}, done: make(chan struct{})}
	m.pending[id] = a
	m.mu.Unlock()
	s, err := m.recoverRuntime(id)
	m.mu.Lock()
	delete(m.pending, id)
	a.session, a.err = s, err
	close(a.done)
	m.mu.Unlock()
	return s, err
}

func (m *Manager) recoverRuntime(id string) (*Session, error) {
	p, err := recoverPending(m.path(id))
	if err != nil {
		return nil, err
	}
	defer func() { _ = p.close() }()
	if !p.state.Runnable() {
		return nil, ErrProvisioning
	}
	// the workspace is checked again before any new work; a broken one
	// must not hide the session's log.
	return m.publishManaged(p, os.Environ())
}

func (info *Info) managed(state event.State) {
	if state.Session.Discovery != nil {
		discovery := *state.Session.Discovery
		info.Discovery = &discovery
		info.Repo = discovery.Repository
	}
	if state.Session.Workspace == nil {
		return
	}
	intent := *state.Session.Workspace
	progress := *state.Workspace
	if progress.Error != nil {
		problem := *progress.Error
		progress.Error = &problem
	}
	info.Workspace, info.Provisioning = &intent, &progress
	info.Repo = intent.Repository
	if !state.Runnable() {
		info.Status = "provisioning"
	}
}

func (m *Manager) publishManaged(p *pendingJournal, env []string) (*Session, error) {
	w, _, err := recordedBinding(m.deps, p.state.Session, p.state.Workspace)
	if err != nil {
		return nil, err
	}
	id := p.state.Session.ID
	s := newSession(
		m.deps,
		p.journal,
		p.state.Session.Cwd,
		env,
		p.state.Session.Parent,
		w.Repository,
	)
	s.state, s.events = p.state, p.events
	s.blobs = newBlobs(m.blobDir(id))
	p.broken = errors.New("journal transferred to runtime")
	if err := s.recoverRuntimeState(); err != nil {
		_ = s.shutdown()
		return nil, err
	}
	m.mu.Lock()
	if m.closed {
		m.mu.Unlock()
		_ = s.shutdown()
		return nil, ErrClosed
	}
	m.sessions[id] = s
	m.mu.Unlock()
	return s, nil
}

func (s *Session) recoverRuntimeState() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	var err error
	if s.state.Turn != "" {
		err = s.endTurnLocked(s.state.Turn, llm.Usage{}, errRestarted)
	}
	err = errors.Join(err, s.discardLocked("the server restarted before it ran"))
	err = errors.Join(err, s.recoverDelegationsLocked())
	// nobody may be watching: a goal waits for its reader to resume it.
	s.pauseGoalLocked("The server restarted")
	return err
}

func existingProject(s *Session, request ProjectRequest) (*Session, error) {
	s.mu.Lock()
	w := s.state.Session.Workspace
	s.mu.Unlock()
	if w == nil || w.RequestHash != requestHash(request) {
		return nil, errors.New("session id belongs to a different request")
	}
	return s, s.verifyWorkspace()
}

func recordedBinding(
	deps *Deps,
	info event.Session,
	selected *event.WorkspaceState,
) (*event.WorkspaceIntent, *event.WorkspaceState, error) {
	if info.Workspace != nil {
		return info.Workspace, selected, nil
	}
	if info.Discovery == nil {
		return nil, nil, errors.New("missing managed discovery context")
	}
	file, err := openReadLog(filepath.Join(deps.Dir, info.Discovery.Owner+".jsonl"))
	if err != nil {
		return nil, nil, errors.New("managed discovery owner is unavailable")
	}
	defer func() { _ = file.Close() }()
	var owner Info
	if err := peekPrefix(io.LimitReader(file, maxProvisioningBytes), &owner); err != nil {
		return nil, nil, err
	}
	w := owner.Workspace
	if w == nil || owner.Provisioning == nil || !owner.Provisioning.Ready ||
		w.ID != info.Discovery.Owner ||
		w.Path != info.Discovery.Root ||
		w.Repository != info.Discovery.Repository ||
		(w.Materialization == "empty-v1") != (info.Discovery.Materialization == "empty-v1") {
		return nil, nil, errors.New("managed discovery owner is not ready or its binding changed")
	}

	return w, owner.Provisioning, nil
}

func verifyManagedBinding(
	deps *Deps,
	info event.Session,
	selected *event.WorkspaceState,
) (*event.WorkspaceIntent, error) {
	if deps.Projects == nil {
		return nil, errors.New("managed workspace verification unavailable")
	}
	w, progress, err := recordedBinding(deps, info, selected)
	if err != nil {
		return nil, err
	}
	id, root, err := deps.Projects.Boundary(info.Cwd)
	if err != nil || id != w.ID || root != w.Path {
		return nil, errors.New("cwd no longer belongs to recorded managed workspace")
	}
	if progress == nil {
		return nil, errors.New("missing selected workspace recipe")
	}
	if err := deps.Projects.Verify(w, progress.RecipeKey); err != nil {
		return nil, err
	}
	return w, nil
}

func awaitProject(
	ctx context.Context,
	a *projectAttempt,
	request ProjectRequest,
) (*Session, error) {
	if requestHash(a.request) != requestHash(request) {
		return nil, errors.New("session id belongs to a different request")
	}
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case <-a.done:
		return a.session, a.err
	}
}

func (p *pendingJournal) recordFailure() error {
	if p.broken != nil {
		return nil
	}
	count := 0
	for _, e := range p.events {
		if e.Type == event.TypeWorkspaceError {
			count++
		}
	}
	if count >= 8 {
		return nil
	}
	return p.append(
		event.Event{
			Type: event.TypeWorkspaceError,
			WorkspaceError: &event.WorkspaceError{
				Phase:   "provision",
				Message: "workspace provisioning failed; retry the original request or inspect managed resources",
			},
		},
	)
}

func readInitial(path string) (event.Event, error) {
	file, err := openReadLog(path)
	if err != nil {
		return event.Event{}, err
	}
	defer func() { _ = file.Close() }()

	line, err := bufio.NewReader(io.LimitReader(file, maxProvisioningBytes)).ReadBytes('\n')
	if err != nil {
		return event.Event{}, nil
	}
	var e event.Event
	if json.Unmarshal(line, &e) != nil {
		return event.Event{}, nil
	}
	return e, nil
}

func openReadLog(path string) (*os.File, error) {
	file, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NOFOLLOW|syscall.O_NONBLOCK, 0)
	if err != nil {
		return nil, err
	}
	info, err := file.Stat()
	if err != nil || !info.Mode().IsRegular() {
		_ = file.Close()
		return nil, errors.New("session log is not a regular file")
	}
	return file, nil
}

// notifyProject never lets transport backpressure block the journal owner.
func notifyProject(listeners []chan<- string, message string) {
	for _, listener := range listeners {
		select {
		case listener <- message:
		default:
		}
	}
}

func (m *Manager) initializeEmpty(
	p *pendingJournal,
	request ProjectRequest,
) (*pendingJournal, error) {
	path, err := m.deps.Projects.Path(request.ID)
	if err != nil {
		return nil, err
	}
	err = p.append(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID:       request.ID,
		Cwd:      path,
		Settings: request.Settings,
		Workspace: &event.WorkspaceIntent{
			Materialization: "empty-v1",
			ID:              request.ID,
			Path:            path,
			RequestHash:     requestHash(request),
		},
	}})
	if err != nil {
		return nil, err
	}
	return p, nil
}
