package session

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/project"
)

func TestReviewedArchiveDirtyRetryAndCopies(t *testing.T) {
	m, _, request, _ := managedManager(t)
	s, err := m.CreateProject(t.Context(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(s.Info().Cwd, "dirty"),
		[]byte("work"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	review := &event.ArchiveReview{
		Summary:  "Approved",
		Labels:   []string{" Go ", "go"},
		Learning: true,
	}
	if err := m.ArchiveReviewed(
		t.Context(),
		request.ID,
		"owner",
		review,
		false,
	); !errors.Is(
		err,
		project.ErrWorkspaceDirty,
	) {
		t.Fatalf("dirty: %v", err)
	}
	info := s.Info()
	if info.Review == nil || info.Review.Time.IsZero() || info.Review.Client != "owner" ||
		len(info.Review.Labels) != 1 {
		t.Fatalf("review: %+v", info.Review)
	}
	approvedTime := info.Review.Time
	info.Review.Labels[0] = "changed"
	peek, err := m.peek(request.ID)
	if err != nil {
		t.Fatal(err)
	}
	if peek.Review == nil || peek.Review.Labels[0] != "go" {
		t.Fatalf("peek: %+v", peek.Review)
	}
	peek.Review.Labels[0] = "changed"
	again, err := m.peek(request.ID)
	if err != nil || again.Review.Labels[0] != "go" {
		t.Fatalf("cache aliases: %+v %v", again, err)
	}
	changed := review.Copy()
	changed.Summary = "Drift"
	if err := m.ArchiveReviewed(t.Context(), request.ID, "owner", changed, true); err == nil {
		t.Fatal("changed review accepted")
	}
	if err := m.Archive(t.Context(), request.ID, "owner", true, false); err == nil {
		t.Fatal("keep accepted")
	}
	if err := m.ArchiveReviewed(t.Context(), request.ID, "owner", review, true); err != nil {
		t.Fatal(err)
	}
	if !s.Info().Review.Time.Equal(approvedTime) {
		t.Fatal("retry changed provenance")
	}
}

func TestReviewedArchiveRejectsCompletedLegacyKeptWorkspace(t *testing.T) {
	h := newHarness(t)
	s := h.create("")
	id := s.Info().ID
	if err := h.manager.Archive(t.Context(), id, "", true, false); err != nil {
		t.Fatal(err)
	}
	if err := h.manager.ArchiveReviewed(
		t.Context(),
		id,
		"",
		&event.ArchiveReview{Summary: "late"},
		false,
	); err == nil {
		t.Fatal("reviewed completed legacy archive")
	}
	if s.Info().Review != nil {
		t.Fatal("persisted rejected review")
	}
}

func TestReviewSyncBeforeClose(t *testing.T) {
	h := newHarness(t)
	s := h.create("")
	synced := false
	spy := &archiveSyncFile{journalFile: s.journal.file}
	spy.beforeSync = func() error {
		e := s.events[len(s.events)-1]
		if e.Type == event.TypeArchiveReview {
			if s.state.Closed {
				t.Error("review persisted after close")
			}
			synced = true
		}
		if e.Type == event.TypeClose && !synced {
			t.Error("close preceded durable approval")
		}
		return nil
	}
	s.journal.file = spy
	if err := h.manager.ArchiveReviewed(
		t.Context(),
		s.Info().ID,
		"",
		&event.ArchiveReview{Summary: "approved"},
		false,
	); err != nil {
		t.Fatal(err)
	}
	spy.beforeSync = nil
	if !synced {
		t.Fatal("review was not synced")
	}
}

func TestReviewPendingPeekBeyondTail(t *testing.T) {
	h := newHarness(t)
	s := h.create("")
	if err := s.approveArchive(
		"owner",
		&event.ArchiveReview{Summary: "pending", Labels: []string{"go"}},
		false,
	); err != nil {
		t.Fatal(err)
	}
	for range 12 {
		s.mu.Lock()
		err := s.appendLocked(
			event.Event{Type: event.TypeMeta, Meta: &event.MetaChange{Description: new("tail")}},
		)
		s.mu.Unlock()
		if err != nil {
			t.Fatal(err)
		}
	}
	info, err := h.manager.peek(s.Info().ID)
	if err != nil {
		t.Fatal(err)
	}
	if info.Review == nil || info.Review.Summary != "pending" || info.Archive != nil ||
		info.Status != StatusIdle {
		t.Fatalf("pending record missing: %+v", info)
	}
	reloaded := h.reload(s)
	if got := reloaded.Info(); got.Review == nil || got.Review.Summary != "pending" ||
		got.Status != StatusIdle {
		t.Fatalf("pending approval lost on recovery: %+v", got)
	}
	if err := reloaded.approveArchive("retry", info.Review, false); err != nil {
		t.Fatal(err)
	}
	if got := reloaded.Info().Review; got.Client != "owner" || !got.Time.Equal(info.Review.Time) {
		t.Fatalf("recovery changed provenance: %+v", got)
	}
}

func TestReviewReservedHeadroom(t *testing.T) {
	h := newHarness(t)
	s := h.create("")
	s.journal.size = maxLogBytes
	review := &event.ArchiveReview{
		Summary: strings.Repeat("\x00", 16<<10),
		Draft:   strings.Repeat("\x00", 16<<10),
	}
	if err := h.manager.ArchiveReviewed(t.Context(), s.Info().ID, "", review, false); err != nil {
		t.Fatal(err)
	}
	if s.Info().Archive == nil || !s.Info().Archive.Complete {
		t.Fatal("cleanup did not complete")
	}
}

func TestReviewedArchiveCompletedLegacyRemoved(t *testing.T) {
	h := newHarness(t)
	s := h.create("")
	id := s.Info().ID
	if err := h.manager.Archive(t.Context(), id, "", false, false); err != nil {
		t.Fatal(err)
	}
	before := *s.Info().Archive
	review := &event.ArchiveReview{Summary: "legacy", Labels: []string{"go"}}
	if err := h.manager.ArchiveReviewed(t.Context(), id, "first", review, false); err != nil {
		t.Fatal(err)
	}
	approved := s.Info().Review
	if err := h.manager.ArchiveReviewed(t.Context(), id, "retry", review, false); err != nil {
		t.Fatal(err)
	}
	if got := s.Info(); *got.Archive != before || got.Review.Client != "first" ||
		!got.Review.Time.Equal(approved.Time) {
		t.Fatalf("changed cleanup or provenance: %+v", got)
	}
	reloaded := h.reload(s)
	if got := reloaded.Info(); got.Review == nil || got.Review.Summary != "legacy" ||
		*got.Archive != before {
		t.Fatalf("reloaded: %+v", got)
	}
}

func TestRoutineListingProjectionOwnership(t *testing.T) {
	h := newHarness(t)
	s := h.create("")
	s.mu.Lock()
	s.state.Session.Routine = &event.RoutineRun{
		ID:     "run",
		Input:  &event.Input{Text: "recovery"},
		Source: &event.WorkflowSource{Labels: []string{"go"}},
	}
	s.mu.Unlock()
	info := s.Info()
	if info.Routine.Input != nil {
		t.Fatal("listing exposes recovery input")
	}
	info.Routine.Source.Labels[0] = "changed"
	if s.Info().Routine.Source.Labels[0] != "go" {
		t.Fatal("listing aliases source labels")
	}
	if s.state.Session.Routine.Input == nil {
		t.Fatal("listing removed durable recovery input")
	}
	var peek Info
	peek.header(event.Event{Session: &s.state.Session})
	if peek.Routine.Input != nil {
		t.Fatal("peek exposes recovery input")
	}
	cached := copyArchiveInfo(peek)
	cached.Routine.Source.Labels[0] = "changed"
	if peek.Routine.Source.Labels[0] != "go" {
		t.Fatal("cached listing aliases source labels")
	}
}
