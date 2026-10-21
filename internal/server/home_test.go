package server

import (
	"os"
	"path/filepath"
	"testing"
)

// a leading ~ is the executing server's home (#321).
func TestExpandHome(t *testing.T) {
	home, err := os.UserHomeDir()
	if err != nil {
		t.Skip(err)
	}
	for in, want := range map[string]string{
		"~":         home,
		"~/work/ev": filepath.Join(home, "work/ev"),
		"/abs/~/x":  "/abs/~/x",
		"~other/x":  "~other/x",
		"relative":  "relative",
	} {
		if got := executionCwdOrSame(in); got != want {
			t.Errorf("executionCwd(%q) = %q, want %q", in, got, want)
		}
	}
}

func executionCwdOrSame(in string) string {
	out, err := executionCwd(in)
	if err != nil {
		return in
	}
	return out
}
