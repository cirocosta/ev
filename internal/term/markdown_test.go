package term

import (
	"strings"
	"testing"

	"github.com/charmbracelet/x/ansi"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/mark"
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

func TestUnmarkShowsRefsAsWords(t *testing.T) {
	text := "It [failed](ev:ref/sh1) in [x.go](x.go#L2) and [ok](ev:unsure \"a\")."
	marks := mark.Find(text, nil)
	if got, want := Unmark(text, marks), "It failed in [x.go](x.go#L2) and ok."; got != want {
		t.Fatalf("got %q, want %q", got, want)
	}
	bad := []event.Mark{{Kind: event.MarkRef, Src: [2]int{3, 99}, Text: [2]int{4, 10}}}
	if got := Unmark(text, bad); got != text {
		t.Fatalf("a mark out of range changed the text: %q", got)
	}
}
