package term

import (
	"math/rand/v2"
	"regexp"
	"strings"
	"testing"

	"github.com/charmbracelet/x/ansi"

	"github.com/cirocosta/ev/sdk/go/event"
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
	marks := []event.Mark{
		{Kind: event.MarkRef, Src: [2]int{3, 23}, Text: [2]int{4, 10}},
		{Kind: "unsure", Src: [2]int{47, 66}, Text: [2]int{48, 50}},
	}
	if got, want := Unmark(text, marks), "It failed in [x.go](x.go#L2) and ok."; got != want {
		t.Fatalf("got %q, want %q", got, want)
	}
	bad := []event.Mark{{Kind: event.MarkRef, Src: [2]int{3, 99}, Text: [2]int{4, 10}}}
	if got := Unmark(text, bad); got != text {
		t.Fatalf("a mark out of range changed the text: %q", got)
	}
}

// TestUnpadMatchesTheExpression checks unpad against the regular
// expression it replaced, on random lines of padding-like bytes.
func TestUnpadMatchesTheExpression(t *testing.T) {
	padding := regexp.MustCompile(`(?m)(?:\x1b\[[0-9;]*m| )+$`)
	alphabet := []string{" ", "m", "[", "\x1b", "1", ";", "a", "\n", "\x1b[0m", "\x1b[38;5;1m"}
	r := rand.New(rand.NewPCG(1, 2))
	for range 20000 {
		var b strings.Builder
		for range r.IntN(12) {
			b.WriteString(alphabet[r.IntN(len(alphabet))])
		}
		text := b.String()
		if got, want := unpad(text), padding.ReplaceAllString(text, "\x1b[m"); got != want {
			t.Fatalf("unpad(%q) = %q, want %q", text, got, want)
		}
	}
}
