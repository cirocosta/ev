package term

import (
	"strings"
	"testing"

	"github.com/charmbracelet/x/ansi"
)

func TestMarkdownDoesNotPadLines(t *testing.T) {
	render := Markdown(func() int { return 40 })
	out := render("- one\n- `two`\n\n```go\nfunc main() {}\n```\n\nplain text")
	for line := range strings.SplitSeq(ansi.Strip(out), "\n") {
		if strings.HasSuffix(line, " ") {
			t.Fatalf("line %q ends with padding; it wraps when the terminal narrows", line)
		}
	}
	if !strings.Contains(ansi.Strip(out), "func main() {}") {
		t.Fatalf("code block lost: %q", out)
	}
}
