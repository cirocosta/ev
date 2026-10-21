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
		if got := expandHome(in); got != want {
			t.Errorf("expandHome(%q) = %q, want %q", in, got, want)
		}
	}
}
