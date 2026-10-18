package term

import (
	"regexp"
	"strings"

	"charm.land/glamour/v2"

	"github.com/cirocosta/ev/internal/event"
)

// padding matches the spaces glamour pads each line with to the wrap
// width. Kept, they make every line wrap in two when the terminal gets
// narrower and reflows.
var padding = regexp.MustCompile(`(?m)(?:\x1b\[[0-9;]*m| )+$`)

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
		return padding.ReplaceAllString(strings.Trim(rendered, "\n"), "\x1b[m")
	}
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
	b.WriteString(text[at:])
	return b.String()
}
