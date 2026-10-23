package event

import (
	"strings"
	"testing"
	"time"
)

func TestArchiveReviewValidation(t *testing.T) {
	for _, r := range []ArchiveReview{{}, {Summary: strings.Repeat("x", 16385)}, {Summary: "ok", Draft: strings.Repeat("x", 16385)}, {Summary: "ok", Labels: []string{strings.Repeat("界", 41)}}, {Summary: "ok", Labels: make([]string, 13)}} {
		if err := r.Normalize(); err == nil {
			t.Fatalf("accepted %+v", r)
		}
	}
}

func TestArchiveReviewFoldOwnsLabels(t *testing.T) {
	s := State{}
	if err := s.Apply(
		Event{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID(), Cwd: "/tmp"}},
	); err != nil {
		t.Fatal(err)
	}
	r := &ArchiveReview{Summary: "approved", Labels: []string{" GO ", "go"}, Time: time.Now()}
	e := Event{Seq: 2, Type: TypeArchiveReview, Review: r}
	if err := s.Apply(e); err != nil {
		t.Fatal(err)
	}
	r.Labels[0] = "drift"
	if len(s.Review.Labels) != 1 || s.Review.Labels[0] != "go" {
		t.Fatal("fold aliases record")
	}
	e.Seq = 3
	if err := s.Apply(e); err == nil {
		t.Fatal("replaced immutable record")
	}
}

func TestArchiveReviewCompletedLegacy(t *testing.T) {
	for _, keep := range []bool{false, true} {
		t.Run(map[bool]string{false: "removed", true: "kept"}[keep], func(t *testing.T) {
			s := State{Archive: &Archive{Complete: true, KeepWorkspace: keep}, Closed: true}
			before := *s.Archive
			err := s.applyArchiveReview(
				Event{Review: &ArchiveReview{Summary: "legacy", Time: time.Now()}},
			)
			if keep && (err == nil || s.Review != nil) {
				t.Fatal("reviewed retained workspace")
			}
			if !keep && (err != nil || s.Review == nil) {
				t.Fatalf("removed legacy: %v", err)
			}
			if *s.Archive != before {
				t.Fatal("review changed immutable cleanup")
			}
		})
	}
}
