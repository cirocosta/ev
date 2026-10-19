// Package memory keeps facts that save work later: what a session
// learned, what holds on a machine, and what holds for a project. A
// session's facts live in its log; this package stores the machine and
// project facts of a server as versions in JSON lines files, and holds
// what both share: checks, edits, and the choice of facts a turn sees.
package memory

import (
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"regexp"
	"slices"
	"strings"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
)

// Bounds of a fact and of a scope.
const (
	MaxText       = 300
	MaxTags       = 5
	MaxFacts      = 200
	MaxSession    = 100
	maxTagRunes   = 32
	maxReasonText = 300
)

// ErrNotFound reports an unknown fact.
var ErrNotFound = errors.New("no such fact")

// Similar rejects a fact close to one its scope already holds.
type Similar struct {
	Fact event.Fact
}

func (e *Similar) Error() string {
	return fmt.Sprintf("a similar %s fact exists, %s: %q; update it instead, "+
		"or reword this one if it says something different", e.Fact.Level, e.Fact.ID, e.Fact.Text)
}

// Draft is a new fact before it has an id.
type Draft struct {
	Level  string   `json:"level"`
	Scope  string   `json:"scope,omitzero"`
	Text   string   `json:"text"`
	Tags   []string `json:"tags,omitzero"`
	Pinned bool     `json:"pinned,omitzero"`
}

// Edit changes a fact; a nil field keeps its value, and a Level moves
// the fact to that level and Scope.
type Edit struct {
	Text      *string   `json:"text,omitzero"`
	Tags      *[]string `json:"tags,omitzero"`
	Pinned    *bool     `json:"pinned,omitzero"`
	Forgotten *bool     `json:"forgotten,omitzero"`
	Level     string    `json:"level,omitzero"`
	Scope     string    `json:"scope,omitzero"`
	// Verify marks the fact confirmed now; a new text always does.
	Verify bool   `json:"verify,omitzero"`
	Reason string `json:"reason,omitzero"`
}

// NewID returns a fact id: m and ten hex digits.
func NewID() string {
	b := make([]byte, 5)
	_, _ = rand.Read(b)
	return "m" + hex.EncodeToString(b)
}

var idPattern = regexp.MustCompile(`^m[0-9a-f]{10}$`)

// ValidID reports whether id has the form of a fact id.
func ValidID(id string) bool {
	return idPattern.MatchString(id)
}

// New makes the first version of a fact from d, written by source at
// now; it checks the text and tags but not the fact's scope.
func New(d Draft, source event.FactSource, now time.Time) (event.Version, error) {
	text, err := CheckText(d.Text)
	if err != nil {
		return event.Version{}, err
	}
	tags, err := checkTags(d.Tags)
	if err != nil {
		return event.Version{}, err
	}
	if !event.ValidLevel(d.Level) {
		return event.Version{}, fmt.Errorf("level %q is not session, project, or machine", d.Level)
	}
	f := event.Fact{
		ID: NewID(), Level: d.Level, Scope: d.Scope, Text: text, Tags: tags,
		Pinned: d.Pinned, Source: source, Created: now, Updated: now, Verified: now,
	}
	return event.Version{Fact: f, Change: event.ChangeAdd, By: source}, nil
}

// Apply returns the version of f that e makes, written by by at now.
func Apply(f event.Fact, e Edit, by event.FactSource, now time.Time) (event.Version, error) {
	v := event.Version{Fact: f, By: by, Reason: strings.TrimSpace(e.Reason)}
	if err := checkReason(v.Reason); err != nil {
		return v, err
	}
	v.Updated = now
	v.Change = event.ChangeUpdate
	if err := applyText(&v, e); err != nil {
		return v, err
	}
	if err := applyState(&v, f, e); err != nil {
		return v, err
	}
	if e.Verify {
		v.Verified = now
	}
	return v, nil
}

// applyState applies the pin, the level, and whether the fact is
// forgotten, naming the change after the most telling of them.
func applyState(v *event.Version, f event.Fact, e Edit) error {
	if e.Pinned != nil && *e.Pinned != f.Pinned {
		v.Pinned = *e.Pinned
		v.Change = map[bool]string{true: event.ChangePin, false: event.ChangeUnpin}[v.Pinned]
	}
	if e.Level != "" && (e.Level != f.Level || e.Scope != f.Scope) {
		if !event.ValidLevel(e.Level) {
			return fmt.Errorf("level %q is not session, project, or machine", e.Level)
		}
		v.Level, v.Scope, v.Change = e.Level, e.Scope, event.ChangeMove
	}
	if e.Forgotten != nil && *e.Forgotten != f.Forgotten {
		v.Forgotten = *e.Forgotten
		v.Change = map[bool]string{true: event.ChangeForget, false: event.ChangeRestore}[v.Forgotten]
	}
	return nil
}

func applyText(v *event.Version, e Edit) error {
	if e.Text != nil {
		text, err := CheckText(*e.Text)
		if err != nil {
			return err
		}
		if text != v.Text {
			v.Text, v.Verified = text, v.Updated
		}
	}
	if e.Tags != nil {
		tags, err := checkTags(*e.Tags)
		if err != nil {
			return err
		}
		v.Tags = tags
	}
	return nil
}

// Revert returns a version of f that restores the content of an older
// version: its text, tags, pin, level, and whether it was forgotten.
func Revert(f event.Fact, old event.Version, by event.FactSource, now time.Time) event.Version {
	v := event.Version{Fact: f, Change: event.ChangeRevert, By: by}
	v.Text, v.Tags, v.Pinned, v.Forgotten = old.Text, old.Tags, old.Pinned, old.Forgotten
	v.Level, v.Scope = old.Level, old.Scope
	v.Updated, v.Verified = now, old.Verified
	return v
}

// CheckText trims a fact's text and refuses one that is empty, too
// long, or looks like it holds a secret.
func CheckText(text string) (string, error) {
	text = strings.Join(strings.Fields(text), " ")
	switch {
	case text == "":
		return "", errors.New("the fact's text is empty")
	case utf8.RuneCountInString(text) > MaxText:
		return "", fmt.Errorf("a fact has at most %d characters; keep it to one or two sentences",
			MaxText)
	}
	if why, ok := Secret(text); ok {
		return "", fmt.Errorf("refused: %s; never store secrets, only where to find them", why)
	}
	return text, nil
}

func checkTags(tags []string) ([]string, error) {
	if len(tags) > MaxTags {
		return nil, fmt.Errorf("a fact has at most %d tags", MaxTags)
	}
	var out []string
	for _, tag := range tags {
		tag = strings.ToLower(strings.TrimSpace(tag))
		switch {
		case tag == "" || slices.Contains(out, tag):
			continue
		case utf8.RuneCountInString(tag) > maxTagRunes || strings.ContainsAny(tag, " \t\n"):
			return nil, fmt.Errorf("a tag is one word of at most %d characters", maxTagRunes)
		}
		if _, ok := Secret(tag); ok {
			return nil, errors.New("refused: a tag looks like a secret")
		}
		out = append(out, tag)
	}
	return out, nil
}

func checkReason(reason string) error {
	if utf8.RuneCountInString(reason) > maxReasonText {
		return fmt.Errorf("a reason has at most %d characters", maxReasonText)
	}
	if _, ok := Secret(reason); ok {
		return errors.New("refused: the reason looks like it holds a secret")
	}
	return nil
}

// FindSimilar returns a fact of facts close to text, other than the fact
// with id skip.
func FindSimilar(facts []event.Fact, text, skip string) (event.Fact, bool) {
	for _, f := range facts {
		if f.ID != skip && !f.Forgotten && similar(f.Text, text) {
			return f, true
		}
	}
	return event.Fact{}, false
}

// After returns a time after prev and no earlier than now, so that a
// change always supersedes the version it changes, even when this
// machine's clock is behind the one that wrote that version.
func After(prev, now time.Time) time.Time {
	if now.After(prev) {
		return now
	}
	return prev.Add(time.Microsecond)
}
