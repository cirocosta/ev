package cli

import (
	"strings"

	"charm.land/glamour/v2"

	"github.com/cirocosta/gx/internal/term"
)

// markdown returns a renderer of complete assistant messages for the
// editor's width. It falls back to plain text when rendering fails.
func markdown(editor interface{ Width() int }) func(string) string {
	var (
		renderer *glamour.TermRenderer
		width    int
	)
	return func(text string) string {
		if renderer == nil || width != editor.Width() {
			width = editor.Width()
			renderer, _ = glamour.NewTermRenderer(
				glamour.WithStandardStyle("light"),
				glamour.WithWordWrap(max(width-2, 20)),
			)
		}
		if renderer == nil {
			return term.Sanitize(text)
		}
		rendered, err := renderer.Render(term.Sanitize(text))
		if err != nil {
			return term.Sanitize(text)
		}
		return strings.Trim(rendered, "\n")
	}
}
