package term

import (
	"fmt"
	"strconv"
	"strings"
	"testing"
)

// screen is a small terminal model: it prints text with deferred
// wrapping, scrolls at the bottom, and understands the cursor movement
// and erase sequences the editor writes. It ignores other sequences.
type screen struct {
	rows     [][]rune
	row, col int
}

func newScreen(width, height int) *screen {
	s := &screen{rows: make([][]rune, height)}
	for i := range s.rows {
		s.rows[i] = []rune(strings.Repeat(" ", width))
	}
	return s
}

func (s *screen) Write(p []byte) (int, error) {
	text := []rune(string(p))
	for i := 0; i < len(text); i++ {
		if text[i] == '\x1b' {
			i = s.escape(text, i)
			continue
		}
		s.put(text[i])
	}
	return len(p), nil
}

func (s *screen) put(r rune) {
	switch r {
	case '\r':
		s.col = 0
	case '\n':
		s.lineFeed()
	default:
		if s.col == len(s.rows[0]) {
			s.col = 0
			s.lineFeed()
		}
		s.rows[s.row][s.col] = r
		s.col++
	}
}

func (s *screen) lineFeed() {
	if s.row < len(s.rows)-1 {
		s.row++
		return
	}
	s.rows = append(s.rows[1:], []rune(strings.Repeat(" ", len(s.rows[0]))))
}

// escape applies the CSI sequence at text[i] and returns its last index.
func (s *screen) escape(text []rune, i int) int {
	end := i + 2
	for end < len(text) && (text[end] < 0x40 || text[end] > 0x7e) {
		end++
	}
	n, err := strconv.Atoi(string(text[i+2 : end]))
	if err != nil {
		n = 1
	}
	switch text[end] {
	case 'A':
		s.row = max(s.row-n, 0)
	case 'C':
		s.col = min(s.col+n, len(s.rows[0])-1)
	case 'J':
		s.rows[s.row] = append(
			s.rows[s.row][:s.col],
			[]rune(strings.Repeat(" ", len(s.rows[0])-s.col))...)
		for r := s.row + 1; r < len(s.rows); r++ {
			s.rows[r] = []rune(strings.Repeat(" ", len(s.rows[0])))
		}
	}
	return end
}

func (s *screen) line(i int) string { return strings.TrimRight(string(s.rows[i]), " ") }

func TestEditorKeepsComposerAtBottomWhenRegionShrinks(t *testing.T) {
	cases := map[string]struct{ grow, shrink func(*Editor) }{
		"status": {
			grow:   func(e *Editor) { e.SetStatus("working") },
			shrink: func(e *Editor) { e.SetStatus("") },
		},
		"queued": {
			grow:   func(e *Editor) { e.SetQueued([]string{"a", "b"}) },
			shrink: func(e *Editor) { e.SetQueued(nil) },
		},
		"draft": {
			grow:   func(e *Editor) { e.SetDraft(strings.Repeat("word ", 20)) },
			shrink: func(e *Editor) { e.SetDraft("") },
		},
	}
	for name, c := range cases {
		t.Run(name, func(t *testing.T) {
			s := newScreen(40, 10)
			e := NewEditor(s, 40)
			c.grow(e)
			for i := range 20 {
				_, _ = fmt.Fprintf(e, "line %d\n", i)
			}
			c.shrink(e)
			e.Draw()
			if got := s.line(9); got != ">" {
				t.Fatalf("bottom row = %q, want the composer; cursor row %d", got, s.row)
			}
			_, _ = fmt.Fprint(e, "one\n")
			if got := s.line(9); got != ">" {
				t.Fatalf("after a write, bottom row = %q, want the composer", got)
			}
		})
	}
}

func TestEditorDoesNotPadAfterScrollbackFillsTheGap(t *testing.T) {
	s := newScreen(40, 10)
	e := NewEditor(s, 40)
	e.SetStatus("working")
	e.Draw()
	e.SetStatus("")
	e.Draw()
	_, _ = fmt.Fprintf(e, "%s\n", strings.Repeat("x", 100))
	if got := s.line(3); got != ">" {
		t.Fatalf("row 3 = %q, want the composer right below 3 wrapped rows", got)
	}
}

func TestEditorDoesNotPadPastTheScreen(t *testing.T) {
	s := newScreen(40, 8)
	e := NewEditor(s, 40)
	e.lines = 8
	for i := range 20 {
		_, _ = fmt.Fprintf(e, "line %d\n", i)
	}
	e.SetStatus("working")
	e.SetQueued([]string{"a", "b", "c"})
	e.SetDraft(strings.Repeat("word ", 30))
	e.SetStatus("")
	e.SetQueued(nil)
	e.SetDraft("")
	_, _ = fmt.Fprint(e, "mark\n")
	for range 5 {
		e.Draw()
	}
	// the region fills at most all rows but one, so redraws do not scroll.
	if s.line(0) != "mark" || s.line(6) != ">" {
		t.Fatalf("rows 0, 6 = %q, %q; redraws scrolled the output away", s.line(0), s.line(6))
	}
}
