package cli

import (
	"strings"
	"unicode"

	evapi "github.com/cirocosta/ev/sdk/go/api"
)

// displayTitle follows SessionInfo::display_title, including an explicit empty
// title suppressing the generated name in favor of the initial prompt.
func displayTitle(info evapi.SessionInfo) string {
	name := ""
	if info.Meta != nil && info.Meta.Title != nil {
		name = info.Meta.Title.Text
	} else if info.Label != nil {
		name = info.Label.Title
	}
	if name != "" {
		return name
	}
	first, _, _ := strings.Cut(info.Title, "\n")
	return strings.TrimSuffix(first, "\r")
}

// table cells must not introduce tabwriter columns or additional rows.
func singleLine(text string) string {
	return strings.Map(func(r rune) rune {
		if unicode.IsControl(r) || r == '\u2028' || r == '\u2029' {
			return ' '
		}
		return r
	}, text)
}
