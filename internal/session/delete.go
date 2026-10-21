package session

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

// deletion marks a session whose deletion is in progress. Work on that id
// waits for done; other sessions never wait on a deletion.
type deletion struct {
	done chan struct{}
	// workspace is the managed workspace the deletion may remove, set
	// before dependents are checked, so no new session starts inside it.
	workspace string
}

// Delete permanently removes an archived session. The journal is removed last.
// force only acknowledges workspace dirtiness, never retained dependencies.
func (m *Manager) Delete(ctx context.Context, id string, workspace, force bool) error {
	if !event.ValidID(id) {
		return ErrNotFound
	}
	d, s, err := m.beginDelete(ctx, id)
	if err != nil {
		return err
	}
	defer m.endDelete(id, d)
	if s != nil {
		if err := m.retire(id, s); err != nil {
			return err
		}
	}
	return m.deleteStored(ctx, d, id, workspace, force)
}

// retire stops a loaded session for deletion. A deletion its links refuse
// leaves it loaded, so its open streams go on.
func (m *Manager) retire(id string, s *Session) error {
	links := s.links()
	err := m.checkDeleteParent(links.Parent)
	if err == nil {
		err = m.checkDeleteDependents(id, links)
	}
	if err != nil {
		m.mu.Lock()
		m.sessions[id] = s
		m.mu.Unlock()
		m.deps.touch()
		return err
	}
	return s.retireDeleted()
}

// beginDelete waits out provisioning and other deletions of id, then marks
// it deleting and takes its loaded session out of the manager.
func (m *Manager) beginDelete(ctx context.Context, id string) (*deletion, *Session, error) {
	for {
		d, s, err := m.tryBeginDelete(ctx, id)
		if d != nil || err != nil {
			return d, s, err
		}
	}
}

// tryBeginDelete makes one attempt; it returns no deletion and no error
// when the caller should try again.
func (m *Manager) tryBeginDelete(ctx context.Context, id string) (*deletion, *Session, error) {
	m.mu.Lock()
	closed, wait, s := m.closed, m.busyLocked(id), m.sessions[id]
	m.mu.Unlock()
	if closed {
		return nil, nil, ErrClosed
	}
	if wait != nil {
		return nil, nil, waitFor(ctx, wait)
	}
	// Info takes the session's lock; read it outside the manager's.
	if s != nil && s.Info().Status != StatusClosed {
		return nil, nil, invalid{errors.New("archive the session before deleting it")}
	}
	return m.markDeleting(id, s), s, nil
}

// markDeleting marks id deleting unless its state changed since s was read.
func (m *Manager) markDeleting(id string, s *Session) *deletion {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.closed || m.busyLocked(id) != nil || m.sessions[id] != s {
		return nil
	}
	d := &deletion{done: make(chan struct{})}
	m.deleting[id] = d
	delete(m.sessions, id)
	m.deps.touch()
	return d
}

func waitFor(ctx context.Context, done <-chan struct{}) error {
	select {
	case <-done:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	}
}

func (m *Manager) endDelete(id string, d *deletion) {
	m.mu.Lock()
	delete(m.deleting, id)
	m.mu.Unlock()
	// the log, its records and the session are gone, or stay as they were.
	m.deps.touch()
	close(d.done)
}

// busyLocked returns what to wait for before deleting id: its provisioning
// or recovery, a fork into it or from it, or another deletion of it.
func (m *Manager) busyLocked(id string) <-chan struct{} {
	if a := cmp.Or(m.forking[id], m.forkSources[id]); a != nil {
		return a.done
	}
	if a := m.pending[id]; a != nil {
		return a.done
	}
	if d := m.deleting[id]; d != nil {
		return d.done
	}
	return nil
}

// errDeleting refuses a session while it is being deleted.
var errDeleting = fmt.Errorf("%w: it is being deleted", ErrClosed)

// awaitDeletion waits until no deletion of id is in progress.
func (m *Manager) awaitDeletion(id string) {
	for {
		m.mu.Lock()
		d := m.deleting[id]
		m.mu.Unlock()
		if d == nil {
			return
		}
		<-d.done
	}
}

// checkDeletingLocked refuses a session that would depend on one being
// deleted: its own id, its parent, or a cwd in the workspace being removed.
func (m *Manager) checkDeletingLocked(
	id, cwd string,
	parent *event.Parent,
	discovery *event.DiscoveryContext,
) error {
	refused := invalid{errors.New("a session it depends on is being deleted; retry")}
	if m.deleting[id] != nil || parent != nil && m.deleting[parent.Session] != nil {
		return refused
	}
	// discovery resolves symlinks, which the path check below does not.
	if discovery != nil && m.deleting[discovery.Owner] != nil {
		return refused
	}
	for _, d := range m.deleting {
		if inside(d.workspace, cwd) {
			return refused
		}
	}
	return nil
}

func inside(dir, path string) bool {
	if dir == "" {
		return false
	}
	rel, err := filepath.Rel(dir, path)
	return err == nil && filepath.IsLocal(rel)
}

func (m *Manager) deleteStored(
	ctx context.Context,
	d *deletion,
	id string,
	workspace, force bool,
) error {
	p, err := m.recoverPending(id)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	defer func() { _ = p.close() }()
	if err := m.checkDelete(ctx, d, id, p.state, workspace, force); err != nil {
		return err
	}
	if err := p.recordDelete(workspace); err != nil {
		return err
	}
	if err := m.removeWorkspace(ctx, p.state, workspace, force); err != nil {
		return err
	}
	if err := os.RemoveAll(m.blobDir(id)); err != nil {
		return err
	}
	if err := os.Remove(m.path(id)); err != nil {
		return err
	}
	return syncDirectory(m.deps.Dir)
}

// checkDelete refuses a deletion before anything irreversible happens.
func (m *Manager) checkDelete(
	ctx context.Context,
	d *deletion,
	id string,
	state event.State,
	workspace, force bool,
) error {
	if !state.Closed {
		return invalid{errors.New("archive the session before deleting it")}
	}
	if w := state.Session.Workspace; w != nil {
		m.mu.Lock()
		d.workspace = w.Path
		m.mu.Unlock()
	}
	if err := m.checkDeleteParent(state.Session.Parent); err != nil {
		return err
	}
	if err := m.checkDeleteDependents(id, state.Session); err != nil {
		return err
	}
	return m.preflightWorkspace(ctx, state, workspace, force)
}

func (m *Manager) preflightWorkspace(
	ctx context.Context,
	state event.State,
	workspace, force bool,
) error {
	if state.Delete != nil || !workspace || state.Session.Workspace == nil {
		return nil
	}
	if m.deps.Projects == nil {
		return errors.New("managed workspace cleanup is unavailable; retry on its owning server")
	}
	return m.deps.Projects.PreflightRemove(
		ctx,
		state.Session.Workspace,
		state.Workspace.RecipeKey,
		force,
	)
}

func (m *Manager) removeWorkspace(
	ctx context.Context,
	state event.State,
	workspace, force bool,
) error {
	if !workspace || state.Session.Workspace == nil {
		return nil
	}
	if m.deps.Projects == nil {
		return errors.New("managed workspace cleanup is unavailable; retry on its owning server")
	}
	return m.deps.Projects.Remove(ctx, state.Session.Workspace, state.Workspace.RecipeKey, force)
}

func (m *Manager) checkDeleteDependents(id string, owner event.Session) error {
	entries, err := os.ReadDir(m.deps.Dir)
	if err != nil {
		return err
	}
	for _, entry := range entries {
		other, ok := strings.CutSuffix(entry.Name(), ".jsonl")
		if !ok || other == id || !event.ValidID(other) {
			continue
		}
		if err := m.checkDeleteDependent(other, id, owner.Workspace); err != nil {
			return err
		}
	}
	return nil
}

// checkDeleteParent keeps the child of a live local parent: the parent may
// follow its delegation again and would start the child afresh. A parent
// on another machine is checked by the client.
func (m *Manager) checkDeleteParent(parent *event.Parent) error {
	if parent == nil {
		return nil
	}
	m.mu.Lock()
	s := m.sessions[parent.Session]
	m.mu.Unlock()
	status := ""
	if s != nil {
		status = s.Info().Status
	} else {
		info, err := m.peek(parent.Session)
		if errors.Is(err, fs.ErrNotExist) {
			return nil
		}
		if err != nil {
			return err
		}
		status = info.Status
	}
	if status != StatusClosed {
		return invalid{errors.New("archive the parent session before deleting its subagent")}
	}
	return nil
}

func dependsOn(other event.Session, id string, workspace *event.WorkspaceIntent) bool {
	if other.Parent != nil && other.Parent.Session == id {
		return true
	}
	if other.Discovery != nil && other.Discovery.Owner == id {
		return true
	}
	if workspace == nil {
		return false
	}
	return inside(workspace.Path, other.Cwd)
}

func (s *Session) links() event.Session {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.Session
}

// retireDeleted drains writers before releasing the journal, outside the session lock.
func (s *Session) retireDeleted() error {
	stopErr := s.stop()
	s.mu.Lock()
	s.broken = ErrClosed
	for sub := range s.subs {
		s.dropLocked(sub)
	}
	s.mu.Unlock()
	return errors.Join(stopErr, s.journal.close())
}

func (p *pendingJournal) recordDelete(workspace bool) error {
	if p.state.Delete == nil {
		return p.append(
			event.Event{Type: event.TypeDelete, Delete: &event.DeleteIntent{Workspace: workspace}},
		)
	}
	if workspace != p.state.Delete.Workspace {
		return invalid{errors.New("retry deletion with the original workspace choice")}
	}
	return nil
}

func (m *Manager) checkDeleteDependent(other, id string, workspace *event.WorkspaceIntent) error {
	e, err := readInitial(m.path(other))
	if err != nil {
		return err
	}
	if e.Session == nil {
		return errors.New("cannot verify retained session dependencies")
	}
	if dependsOn(*e.Session, id, workspace) {
		return invalid{
			errors.New("delete dependent sessions before deleting their parent or workspace owner"),
		}
	}
	return nil
}
