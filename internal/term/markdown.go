package term

import (
	"strings"

	"charm.land/glamour/v2"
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
		if renderer == nil || columns != width() {
			columns = width()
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
		return strings.Trim(rendered, "\n")
	}
}
