package session

import (
	"context"
	"errors"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// Archive stops a session, retains its history and releases its owned workspace.
// A failed cleanup can be retried, including after a server restart.
func (m *Manager) Archive(ctx context.Context, id, client string, keepWorkspace, force bool) error {
	return m.archive(ctx, id, client, nil, keepWorkspace, force)
}

// ArchiveReviewed durably approves a record before closing and removing its workspace.
func (m *Manager) ArchiveReviewed(
	ctx context.Context,
	id, client string,
	review *event.ArchiveReview,
	force bool,
) error {
	if review == nil {
		return invalid{errors.New("archive review is required")}
	}
	return m.archive(ctx, id, client, review, false, force)
}

func (m *Manager) archive(
	ctx context.Context,
	id, client string,
	review *event.ArchiveReview,
	keepWorkspace, force bool,
) error {
	s, err := m.Get(id)
	if err != nil {
		return err
	}
	if s.Info().Aside != nil {
		return s.CloseAside(client)
	}
	a, err := m.beginArchive(ctx, id, s, keepWorkspace)
	if err != nil {
		return err
	}
	defer m.endArchive(id, a)
	if err := s.approveArchive(client, review, keepWorkspace); err != nil {
		return err
	}
	if err := s.Close(client); err != nil {
		return err
	}
	return m.finishArchive(ctx, s, keepWorkspace, force)
}

func (m *Manager) finishArchive(ctx context.Context, s *Session, keepWorkspace, force bool) error {
	s.mu.Lock()
	state, broken := s.state, s.broken
	s.mu.Unlock()
	if broken != nil {
		return broken
	}
	if err := m.checkArchiveChoice(ctx, state, keepWorkspace); err != nil {
		return err
	}
	if state.Archive != nil && state.Archive.Complete {
		return nil
	}
	if keepWorkspace {
		return s.recordArchive(true, true)
	}
	if err := s.recordArchive(false, false); err != nil {
		return err
	}
	if err := m.cleanupArchived(ctx, s, force); err != nil {
		return err
	}

	return s.recordArchive(false, true)
}

func (m *Manager) checkArchiveChoice(ctx context.Context, state event.State, keep bool) error {
	if keep {
		if err := m.checkKeepWorkspace(ctx, state); err != nil {
			return err
		}
	}
	if state.Archive != nil && state.Archive.Complete && state.Archive.KeepWorkspace != keep {
		return invalid{
			errors.New("archive cleanup already completed with a different workspace choice"),
		}
	}
	return nil
}

func (m *Manager) cleanupArchived(ctx context.Context, s *Session, force bool) error {
	if s.links().Workspace == nil {
		return nil
	}
	if err := m.checkArchiveDependents(s.Info().ID, s.links()); err != nil {
		return err
	}
	s.mu.Lock()
	state := s.state
	s.mu.Unlock()
	return m.removeWorkspace(ctx, state, force)
}

func (s *Session) recordArchive(keep, complete bool) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	// cleanup must still finish when normal conversation writes fill the log.
	return s.endLocked(
		event.Event{
			Type:    event.TypeArchive,
			Archive: &event.Archive{KeepWorkspace: keep, Complete: complete},
		},
	)
}

// beginArchive serializes this session; only workspace removal needs the
// global provisioning/fork fence before inspecting active dependencies.
func (m *Manager) beginArchive(
	ctx context.Context,
	id string,
	s *Session,
	keep bool,
) (*deletion, error) {
	s.mu.Lock()
	links, archived := s.state.Session, s.state.Archive
	remove := links.Workspace != nil && !keep && (archived == nil || !archived.Complete)
	s.mu.Unlock()
	for {
		a, wait, err := m.tryArchive(id, s, links, remove)
		if a != nil || err != nil {
			return a, err
		}
		if err := waitFor(ctx, wait); err != nil {
			return nil, err
		}
	}
}

func (m *Manager) tryArchive(
	id string,
	s *Session,
	links event.Session,
	remove bool,
) (*deletion, <-chan struct{}, error) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.closed {
		return nil, nil, ErrClosed
	}
	if wait := m.archiveWaitLocked(id, remove); wait != nil {
		return nil, wait, nil
	}
	if m.sessions[id] != s {
		return nil, nil, ErrNotFound
	}
	a := &deletion{done: make(chan struct{})}
	if remove {
		a.workspace = links.Workspace.Path
		m.archiveEpoch++
	}
	m.archiving[id] = a
	return a, nil, nil
}

func (m *Manager) archiveWaitLocked(id string, remove bool) <-chan struct{} {
	if wait := m.busyLocked(id); wait != nil {
		return wait
	}
	if !remove {
		return nil
	}
	for _, a := range m.pending {
		return a.done
	}
	for _, a := range m.forking {
		return a.done
	}
	return nil
}

func (m *Manager) checkArchiveDependents(id string, owner event.Session) error {
	ids, loaded, err := m.scan()
	if err != nil {
		return err
	}
	for _, other := range ids {
		info, err := m.archiveInfo(other, loaded[other])
		if err != nil {
			return err
		}
		if info.ID == id || info.Status == StatusClosed {
			continue
		}
		if dependsOn(
			event.Session{Parent: info.Parent, Discovery: info.Discovery, Cwd: info.Cwd},
			id,
			owner.Workspace,
		) {
			return invalid{
				errors.New("archive active dependent sessions before removing their workspace"),
			}
		}
	}
	return nil
}

func (m *Manager) archiveInfo(id string, s *Session) (Info, error) {
	if s != nil {
		return s.Info(), nil
	}
	return m.peek(id)
}

func (m *Manager) endArchive(id string, a *deletion) {
	m.mu.Lock()
	delete(m.archiving, id)
	if a.workspace != "" {
		m.archiveEpoch++
	}
	close(a.done)
	m.mu.Unlock()
}

func copyArchive(a *event.Archive) *event.Archive {
	if a == nil {
		return nil
	}
	result := *a
	return &result
}

func (m *Manager) checkKeepWorkspace(ctx context.Context, state event.State) error {
	if state.Session.Workspace == nil {
		return nil
	}
	if m.deps.Projects == nil {
		return errors.New("managed workspace cleanup is unavailable; retry on its owning server")
	}
	removing, err := m.deps.Projects.RemovalStarted(
		ctx,
		state.Session.Workspace,
		state.Workspace.RecipeKey,
	)
	if err != nil {
		return err
	}
	if removing {
		return invalid{
			errors.New(
				"workspace removal already started; retry archive without keep workspace to finish cleanup",
			),
		}
	}
	return nil
}

func (s *Session) approveArchive(client string, review *event.ArchiveReview, keep bool) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.controller != "" && s.controller != client {
		return ErrNotController
	}
	if s.broken != nil {
		return s.broken
	}
	if keep && s.state.Review != nil {
		return invalid{errors.New("reviewed archives cannot keep the workspace")}
	}
	if review == nil {
		return nil
	}
	return s.saveReviewLocked(client, review)
}

func (s *Session) saveReviewLocked(client string, review *event.ArchiveReview) error {
	r := review.Copy()
	if err := r.Normalize(); err != nil {
		return invalid{err}
	}
	if s.state.Review != nil {
		if !s.state.Review.SameContent(r) {
			return invalid{
				errors.New("archive review is immutable; retry with the approved record"),
			}
		}
		return nil
	}
	if s.state.Archive != nil && s.state.Archive.Complete && s.state.Archive.KeepWorkspace {
		return invalid{errors.New("cannot review an archive that kept its workspace")}
	}
	r.Client, r.Time = client, time.Now()
	e := event.Event{
		Type:   event.TypeArchiveReview,
		Review: r,
		Seq:    s.state.LastSeq + 1,
		Time:   r.Time,
	}
	data, err := encode(e)
	if err != nil {
		return err
	}
	// reserve the original ending headroom for stopping, discard, close and cleanup.
	if err := s.journal.fits(
		len(data)+(endingHeadroom-reviewHeadroom),
		maxLogBytes+endingHeadroom,
	); err != nil {
		return err
	}
	return s.endLocked(e)
}
