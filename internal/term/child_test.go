package term

import (
	"bytes"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestChildActivityVisible(t *testing.T) {
	for _, color := range []bool{false, true} {
		var out bytes.Buffer
		v := NewView(&out, ViewOptions{Color: color})
		v.calls["same"] = llm.ToolCall{Name: "parent"}
		at := time.Now()
		v.lastTime = at
		for _, child := range []string{"aaaaaaaa", "bbbbbbbb"} {
			if err := v.Apply(
				event.Event{
					Type: event.TypeChildActivity,
					ChildActivity: &event.ChildActivity{
						Child:   child,
						Machine: "host\n\x07",
						Tool:    "shell",
						Call:    "same",
						Failed:  true,
					},
				},
			); err != nil {
				t.Fatal(err)
			}
		}
		text := out.String()
		if !strings.Contains(text, "aaaaaaaa on host: shell") ||
			!strings.Contains(text, "bbbbbbbb on host: shell") {
			t.Fatal(text)
		}
		if strings.Contains(text, "\a") || strings.Count(text, "\n") != 2 {
			t.Fatal(text)
		}
		if color && (!strings.Contains(text, "\x1b[0;2m") || strings.Contains(text, "\x1b[1m")) {
			t.Fatal(text)
		}
		if !color && strings.Contains(text, "\x1b") {
			t.Fatal(text)
		}
		if v.calls["same"].Name != "parent" || !v.lastTime.Equal(at) {
			t.Fatal("changed parent state")
		}
	}
}
