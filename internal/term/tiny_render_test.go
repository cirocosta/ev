package term

import (
	"testing"

	"github.com/charmbracelet/x/ansi"
)

func TestTinyComposerRowsStayWithinWidth(t *testing.T) {
	for _, width := range []int{2, 3, 4} {
		for _, draft := range []string{"abc", "界界", "a\n界"} {
			rows, _, col := layout(fit("> ", width), []rune(draft), len([]rune(draft)), width)
			for _, row := range rows {
				if ansi.StringWidth(row) >= width {
					t.Errorf("width %d, draft %q: row %q wraps", width, draft, row)
				}
			}
			if col >= width {
				t.Errorf("width %d: cursor column %d outside screen", width, col)
			}
		}
	}
}
