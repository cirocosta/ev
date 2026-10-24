package cli

import (
	"bytes"
	"context"
	"strings"
	"testing"
)

func TestDictationIsExplicitLocalHelper(t *testing.T) {
	for _, args := range [][]string{{"dictate"}, {"dictate", "--remote", "xps"}, {"dictate", "--stdio", "extra"}} {
		var out, stderr bytes.Buffer
		code := Run(
			context.Background(),
			args,
			IO{Out: &out, Err: &stderr, Getenv: func(string) string { return "" }},
			"test",
		)
		if code != 1 || out.Len() != 0 ||
			!strings.Contains(stderr.String(), "hold left Option-Space") {
			t.Fatalf(
				"args %v: code %d, stdout %q, stderr %q",
				args,
				code,
				out.String(),
				stderr.String(),
			)
		}
	}
}
