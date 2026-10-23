package term

import (
	"strings"

	"charm.land/glamour/v2"

	"github.com/cirocosta/ev/internal/event"
)

// Markdown returns a renderer of complete assistant messages for the
// width that width returns. It falls back to plain text when rendering
// fails.
func Markdown(width func() int) func(string) string {
	var (
		renderer *glamour.TermRenderer
		columns  int
	)
	return func(text string) string {
		if w := width(); renderer == nil || columns != w {
			columns = w
			renderer, _ = glamour.NewTermRenderer(
				glamour.WithStandardStyle("light"),
				glamour.WithWordWrap(max(columns-2, 20)),
			)
		}
		if renderer == nil {
			return Sanitize(text)
		}
		rendered, err := renderer.Render(Sanitize(text))
		if err != nil {
			return Sanitize(text)
		}
		return unpad(strings.Trim(rendered, "\n"))
	}
}

// unpad replaces the spaces and SGR sequences that end each line with
// one reset. glamour pads each line with spaces to the wrap width;
// kept, they make every line wrap in two when the terminal gets
// narrower and reflows.
func unpad(text string) string {
	var b strings.Builder
	b.Grow(len(text))
	for {
		line, rest, more := strings.Cut(text, "\n")
		if kept := trimPadding(line); len(kept) < len(line) {
			b.WriteString(kept)
			b.WriteString("\x1b[m")
		} else {
			b.WriteString(line)
		}
		if !more {
			return b.String()
		}
		b.WriteByte('\n')
		text = rest
	}
}

// trimPadding removes the spaces and SGR sequences that end line.
func trimPadding(line string) string {
	for {
		if rest, ok := strings.CutSuffix(line, " "); ok {
			line = rest
		} else if rest, ok := cutSGR(line); ok {
			line = rest
		} else {
			return line
		}
	}
}

// cutSGR removes the SGR sequence, ESC [ digits and semicolons m, that
// ends line.
func cutSGR(line string) (string, bool) {
	body, ok := strings.CutSuffix(line, "m")
	if !ok {
		return line, false
	}
	start := strings.LastIndexFunc(
		body,
		func(r rune) bool { return r != ';' && (r < '0' || r > '9') },
	)
	if start < 0 || !strings.HasSuffix(body[:start+1], "\x1b[") {
		return line, false
	}
	return body[:start-1], true
}

// Unmark replaces each ev: link of text with its words, which the
// terminal shows plainly; file links stay links. Marks out of order or
// out of range leave text as it is.
func Unmark(text string, marks []event.Mark) string {
	var b strings.Builder
	at := 0
	for _, m := range marks {
		if m.Kind == event.MarkFile {
			continue
		}
		start, end := m.Src[0], m.Src[1]
		if start < at || m.Text[0] < start || m.Text[1] < m.Text[0] || end < m.Text[1] ||
			end > len(text) {
			return text
		}
		b.WriteString(text[at:start])
		b.WriteString(text[m.Text[0]:m.Text[1]])
		at = end
	}
	if at == 0 {
		return text
	}
	b.WriteString(text[at:])
	return b.String()
}
