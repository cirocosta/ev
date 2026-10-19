package server

import (
	"os"
	"path/filepath"
	"slices"
	"testing"
)

func writeFile(t *testing.T, path, content string) {
	t.Helper()
	if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(content), 0o644); err != nil {
		t.Fatal(err)
	}
}

func origin(url string) string {
	return "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = x\n[remote \"origin\"]\n\turl = " +
		url + "\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
}

// TestFindCheckoutsReadsOriginsTwoLevelsDown finds work trees in the
// directory and under its plain children, follows a linked work tree to
// its repository, and skips hidden, deeper, and origin-less trees.
func TestFindCheckoutsReadsOriginsTwoLevelsDown(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "a/.git/config"), origin("git@github.com:c/a.git"))
	writeFile(t, filepath.Join(dir, "group/b/.git/config"), origin("https://github.com/c/b"))
	writeFile(t, filepath.Join(dir, "group/deep/c/.git/config"), origin("https://github.com/c/c"))
	writeFile(t, filepath.Join(dir, ".hidden/d/.git/config"), origin("https://github.com/c/d"))
	writeFile(t, filepath.Join(dir, "local/.git/config"), "[core]\n\tbare = false\n")
	writeFile(t, filepath.Join(dir, "a/.git/worktrees/wt/commondir"), "../..\n")
	writeFile(
		t,
		filepath.Join(dir, "wt/.git"),
		"gitdir: "+filepath.Join(dir, "a/.git/worktrees/wt")+"\n",
	)
	// a checkout's own subdirectories are not scanned.
	writeFile(t, filepath.Join(dir, "a/sub/.git/config"), origin("https://github.com/c/sub"))
	got := findCheckouts(dir)
	want := []Checkout{
		{Dir: filepath.Join(dir, "a"), Repo: "github.com/c/a"},
		{Dir: filepath.Join(dir, "group/b"), Repo: "github.com/c/b"},
		{Dir: filepath.Join(dir, "wt"), Repo: "github.com/c/a"},
	}
	if !slices.Equal(got, want) {
		t.Fatalf("checkouts = %+v, want %+v", got, want)
	}
	if got := findCheckouts(filepath.Join(dir, "missing")); len(got) != 0 {
		t.Fatalf("a missing directory = %+v", got)
	}
}

func TestCheckoutCacheReusesAScan(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, filepath.Join(dir, "a/.git/config"), origin("https://github.com/c/a"))
	c := &checkoutCache{}
	if got := c.get(dir); len(got) != 1 {
		t.Fatalf("first scan = %+v", got)
	}
	writeFile(t, filepath.Join(dir, "b/.git/config"), origin("https://github.com/c/b"))
	if got := c.get(dir); len(got) != 1 {
		t.Fatalf("a scan within a minute is reused, got %+v", got)
	}
	var none *checkoutCache
	if none.get(dir) != nil || c.get("") != nil {
		t.Fatal("no cache or no directory scans nothing")
	}
}
