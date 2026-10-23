package session

import (
	"errors"
	"io/fs"
	"strings"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// Changes describes each file the session changed, in the order it first
// changed them, from before the first change to what the file holds now.
// It reads the files after it lets go of the session.
func (s *Session) Changes() []event.FileChange {
	s.mu.Lock()
	if s.state.Session.Aside != nil {
		s.mu.Unlock()
		return nil
	}
	files := touchedFiles(s.events)
	s.mu.Unlock()
	changes := make([]event.FileChange, 0, len(files))
	for _, f := range files {
		changes = append(changes, f.change())
	}
	return changes
}

// touched is what the log says of one file the session changed.
type touched struct {
	first      event.EditFacts
	edits      int
	humanEdits int
	// chained is set while each change started from the version the
	// change before it left.
	chained bool
	last    string
}

// touchedFiles collects the file changes of a log, by path, in the order
// of their first change.
func touchedFiles(events []event.Event) []*touched {
	var files []*touched
	byPath := make(map[string]*touched)
	for _, e := range events {
		edit := eventEdit(e)
		if edit == nil {
			continue
		}
		f, ok := byPath[edit.Path]
		if !ok {
			f = &touched{first: *edit, chained: true}
			byPath[edit.Path] = f
			files = append(files, f)
		} else if edit.BeforeHash == "" || edit.BeforeHash != f.last {
			f.chained = false
		}
		f.edits++
		if e.Type == event.TypeFileEdit {
			f.humanEdits++
		}
		f.last = edit.AfterHash
	}
	return files
}

// change compares the file now with its first version. It shows no diff
// that it cannot vouch for: without the first version only the steps
// can show, and a change made elsewhere is named in the note.
func (f *touched) change() event.FileChange {
	first := f.first
	c := event.FileChange{
		Path:       first.Path,
		Edits:      f.edits,
		Created:    first.Created,
		HumanEdits: f.humanEdits,
	}
	if !first.Created && (first.BeforeHash == "" || tool.Hash(first.Before) != first.BeforeHash) {
		c.Note = "Its first version was not kept, so only its steps show."
		return c
	}
	now, err := tool.ReadText(first.Path)
	gone := errors.Is(err, fs.ErrNotExist)
	if err != nil && !gone {
		c.Note = "It is not a text file now."
		return c
	}
	c.Net, c.Added, c.Removed = tool.Diff(first.Path, first.Before, now)
	var notes []string
	if gone {
		notes = append(notes, "It is gone now.")
	}
	if !f.chained {
		notes = append(notes, "It also changed outside this session between its changes.")
	}
	if !gone && f.last != "" && tool.Hash(now) != f.last {
		notes = append(notes, "It changed after this session last changed it.")
	}
	c.Note = strings.Join(notes, " ")
	return c
}

func eventEdit(e event.Event) *event.EditFacts {
	if e.Type == event.TypeFileEdit && e.FileEdit != nil {
		return &e.FileEdit.Edit
	}
	m := e.Message
	if m == nil || m.Role != llm.Tool || m.Failed || m.Facts == nil {
		return nil
	}
	return m.Facts.Edit
}
