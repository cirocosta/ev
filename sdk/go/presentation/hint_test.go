package presentation

import (
	"testing"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

func TestCallHint(t *testing.T) {
	for args, want := range map[string]string{
		`{"task":"run   make test","machine":"xps"}`: "xps: run make test",
		`{"task":"count files"}`:                     "count files",
		`{"session":"9c0d11aa2b3c","machine":"xps"}`: "9c0d11aa2b3c",
		`{"command":"ls"}`:                           "ls",
		`{"command":"a\rb\u001b[31mc"}`:              "ab[31mc",
	} {
		if got := CallHint(llm.ToolCall{Arguments: []byte(args)}); got != want {
			t.Errorf("hint(%s) = %q, want %q", args, got, want)
		}
	}
}
