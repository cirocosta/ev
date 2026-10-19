package session

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

// Delete permanently removes an archived session. The journal is removed last.
// force only acknowledges workspace dirtiness, never retained dependencies.
func (m *Manager) Delete(ctx context.Context, id string, workspace, force bool) error {
	if !event.ValidID(id) {
		return ErrNotFound
	}
	m.lifecycle.Lock()
	defer m.lifecycle.Unlock()
	m.mu.Lock()
	s, pending, closed := m.sessions[id], m.pending[id] != nil, m.closed
	m.mu.Unlock()
	if closed {
		return ErrClosed
	}
	if pending {
		return ErrProvisioning
	}
	if s != nil {
		if s.Info().Status != StatusClosed {
			return invalid{errors.New("archive the session before deleting it")}
		}
		err := s.retireDeleted()
		m.mu.Lock()
		delete(m.sessions, id)
		m.mu.Unlock()
		if err != nil {
			return err
		}
	}
	return m.deleteStored(ctx, id, workspace, force)
}

func (m *Manager) deleteStored(ctx context.Context, id string, workspace, force bool) error {
	p, err := recoverPending(m.path(id))
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	defer func() { _ = p.close() }()
	if !p.state.Closed {
		return invalid{errors.New("archive the session before deleting it")}
	}
	if err := m.checkDeleteDependents(id, p.state.Session); err != nil {
		return err
	}
	if err := m.preflightWorkspace(ctx, p.state, workspace, force); err != nil {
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
	rel, err := filepath.Rel(workspace.Path, other.Cwd)
	return err == nil && filepath.IsLocal(rel)
}

// retireDeleted drains writers before releasing the journal, outside the session lock.
func (s *Session) retireDeleted() error {
	s.stop()
	s.mu.Lock()
	s.broken = ErrClosed
	for sub := range s.subs {
		s.dropLocked(sub)
	}
	s.mu.Unlock()
	return s.journal.close()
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
