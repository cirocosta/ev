package term

import (
	"regexp"
	"strings"

	"charm.land/glamour/v2"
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
