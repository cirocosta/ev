package term

import (
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestSubagentCallHint(t *testing.T) {
	for args, want := range map[string]string{
		`{"task":"run   make test","machine":"xps"}`: "xps: run make test",
		`{"task":"count files"}`:                     "count files",
		`{"session":"9c0d11aa2b3c","machine":"xps"}`: "9c0d11aa2b3c",
		`{"command":"ls"}`:                           "ls",
	} {
		if got := callHint(llm.ToolCall{Arguments: []byte(args)}); got != want {
			t.Errorf("hint(%s) = %q, want %q", args, got, want)
		}
	}
}

func TestCallHintDropsControlCharacters(t *testing.T) {
	if got := callHint(
		llm.ToolCall{Arguments: []byte(`{"command":"a\rb\u001b[31mc"}`)},
	); got != "ab[31mc" {
		t.Fatalf("hint = %q", got)
	}
}
