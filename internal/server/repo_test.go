package server

import (
	"os/exec"
	"testing"

	"github.com/cirocosta/ev/internal/session"
)

func TestReposFill(t *testing.T) {
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("no git")
	}
	repo, plain := t.TempDir(), t.TempDir()
	for _, args := range [][]string{
		{"init", "-q", repo},
		{"-C", repo, "remote", "add", "origin", "git@github.com:cirocosta/ev.git"},
	} {
		if out, err := exec.Command("git", args...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
	}
	infos := []session.Info{{Cwd: repo}, {Cwd: plain}, {Cwd: repo}}
	newRepos().fill(infos)
	want := []string{"github.com/cirocosta/ev", "", "github.com/cirocosta/ev"}
	for i, info := range infos {
		if info.Repo != want[i] {
			t.Errorf("infos[%d].Repo = %q, want %q", i, info.Repo, want[i])
		}
	}
}
