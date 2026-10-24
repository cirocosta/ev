package cli

import (
	"context"
	"strings"
	"testing"
)

func TestListingHelpAndUsage(t *testing.T) {
	for _, command := range []string{"sessions", "projects", "machines"} {
		for _, arg := range []string{"-h", "--bogus", "--remote"} {
			if command == "machines" && arg == "--remote" {
				continue
			}
			t.Run(command+arg, func(t *testing.T) {
				var out, stderr strings.Builder
				code := Run(
					context.Background(),
					[]string{command, arg},
					IO{Out: &out, Err: &stderr, Getenv: func(string) string { return "" }},
					"test",
				)
				want := 2
				if arg == "-h" {
					want = 0
				}
				if code != want {
					t.Errorf("exit %d want %d: %s", code, want, stderr.String())
				}
				text := out.String() + stderr.String()
				if strings.Count(text, "Usage:") != 1 || strings.Contains(text, "ev ask") {
					t.Errorf("not focused single usage: %s", text)
				}
				if arg == "--bogus" && strings.Count(text, "flag provided but not defined") != 1 {
					t.Errorf("duplicate diagnostic: %s", text)
				}
			})
		}
	}
}
