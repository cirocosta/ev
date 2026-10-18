package term

import (
	"bytes"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestChildActivityVisible(t *testing.T) {
	for _, color := range []bool{false, true} {
		var out bytes.Buffer
		v := NewView(&out, ViewOptions{Color: color})
		if err := v.Apply(event.Event{
			Type: event.TypeChildActivity,
			ChildActivity: &event.ChildActivity{
				Child: "aaaaaaaa", Machine: "host\n\x07", Tool: "shell", Failed: true,
			},
		}); err != nil {
			t.Fatal(err)
		}
		text := out.String()
		if !strings.Contains(text, "aaaaaaaa on host: shell") ||
			strings.Contains(text, "\a") || strings.Count(text, "\n") != 1 {
			t.Fatal(text)
		}
		// the line stays dim through its nested resets.
		if color && (!strings.Contains(text, "\x1b[0;2m") || strings.Contains(text, "\x1b[1m")) {
			t.Fatal(text)
		}
		if !color && strings.Contains(text, "\x1b") {
			t.Fatal(text)
		}
	}
}
