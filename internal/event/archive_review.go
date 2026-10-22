package event

import (
	"errors"
	"slices"
	"strings"
	"time"
	"unicode/utf8"
)

// TypeArchiveReview records approval before archive cleanup starts.
const TypeArchiveReview = "archive.review"

// ArchiveReview is the immutable approved archive record.
type ArchiveReview struct {
	Summary  string    `json:"summary"`
	Draft    string    `json:"draft,omitempty"`
	Labels   []string  `json:"labels"`
	Learning bool      `json:"learning"`
	Client   string    `json:"client"`
	Time     time.Time `json:"time"`
}

// Copy returns an independent record.
func (r *ArchiveReview) Copy() *ArchiveReview {
	if r == nil {
		return nil
	}
	result := *r
	result.Labels = slices.Clone(r.Labels)
	return &result
}

// Normalize validates user content and canonicalizes labels.
func (r *ArchiveReview) Normalize() error {
	if strings.TrimSpace(r.Summary) == "" || len(r.Summary) > 16<<10 {
		return errors.New("archive summary is required and must not exceed 16 KiB")
	}
	if len(r.Draft) > 16<<10 {
		return errors.New("archive draft must not exceed 16 KiB")
	}
	if len(r.Labels) > 12 {
		return errors.New("archive permits at most 12 labels")
	}
	labels := make([]string, 0, len(r.Labels))
	for _, label := range r.Labels {
		label = strings.ToLower(strings.TrimSpace(label))
		if label == "" || utf8.RuneCountInString(label) > 40 {
			return errors.New("archive labels must contain 1 to 40 runes")
		}
		if !slices.Contains(labels, label) {
			labels = append(labels, label)
		}
	}
	r.Labels = labels
	return nil
}

// SameContent compares approved content without server provenance.
func (r *ArchiveReview) SameContent(other *ArchiveReview) bool {
	return other != nil && r.Summary == other.Summary && r.Draft == other.Draft &&
		r.Learning == other.Learning &&
		slices.Equal(r.Labels, other.Labels)
}

func (s *State) applyArchiveReview(e Event) error {
	if e.Review == nil {
		return errors.New("archive review is required")
	}
	if s.Archive != nil && s.Archive.Complete && s.Archive.KeepWorkspace {
		return errors.New("cannot review an archive that kept its workspace")
	}
	r := e.Review.Copy()
	if err := r.Normalize(); err != nil {
		return err
	}
	if r.Time.IsZero() {
		return errors.New("archive review approval time is required")
	}
	if s.Review != nil {
		return errors.New("archive review is immutable")
	}
	s.Review = r
	return nil
}
