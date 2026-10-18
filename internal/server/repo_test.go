package server

import (
	"os/exec"
	"testing"

	"github.com/cirocosta/ev/internal/session"
)

func TestNormalizeRemote(t *testing.T) {
	for url, want := range map[string]string{
		"git@github.com:cirocosta/ev.git\n":        "github.com/cirocosta/ev",
		"https://github.com/cirocosta/ev.git":      "github.com/cirocosta/ev",
		"https://github.com/cirocosta/ev/":         "github.com/cirocosta/ev",
		"https://user:token@GitHub.com/a/b":        "github.com/a/b",
		"ssh://git@github.com:22/cirocosta/ev.git": "github.com/cirocosta/ev",
		"file:///srv/git/ev.git":                   "/srv/git/ev",
		"/srv/git/ev.git":                          "/srv/git/ev",
		"../ev":                                    "../ev",
		"":                                         "",
	} {
		if got := normalizeRemote(url); got != want {
			t.Errorf("normalizeRemote(%q) = %q, want %q", url, got, want)
		}
	}
}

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
