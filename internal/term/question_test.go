package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestSuggestedOptionsAreMarked(t *testing.T) {
	var out bytes.Buffer
	v := NewView(&out, ViewOptions{})
	err := v.question(&event.Question{ID: "q", Questions: []event.Query{{
		Question: "Which?",
		Options:  []event.Option{{Title: "first"}, {Title: "second", Recommended: true}},
	}}})
	if err != nil {
		t.Fatal(err)
	}
	lines := strings.Split(out.String(), "\n")
	if len(lines) < 3 || strings.Contains(lines[1], "suggested") ||
		!strings.Contains(lines[2], "2. second (suggested)") {
		t.Fatalf("got %q", out.String())
	}
}
