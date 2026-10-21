package cli

import (
	"testing"

	"github.com/cirocosta/ev/internal/server"
)

// a dirty build is a branch under test; it must not take over the
// server that runs the user's sessions (#339).
func TestDirtyBuildKeepsTheRunningServer(t *testing.T) {
	running := server.Info{API: server.API, Build: "3b49fc5-123-456"}
	for _, tc := range []struct {
		build string
		keeps bool
	}{
		{"3b49fc5-123-456", true},
		{"c5afd7a-789-1011", false},
		{"0af26c3-dirty-789-1011", true},
	} {
		a := &app{build: tc.build}
		if got := a.keeps(running, true); got != tc.keeps {
			t.Errorf("build %s keeps=%v, want %v", tc.build, got, tc.keeps)
		}
	}
	other := server.Info{API: server.API - 1, Build: "old-1-2"}
	if (&app{build: "x-dirty-1-2"}).keeps(other, true) {
		t.Error("an incompatible server must still be replaced")
	}
	if got := shortBuild("0af26c3-dirty-789-1011"); got != "0af26c3-dirty" {
		t.Errorf("shortBuild = %q", got)
	}
}
