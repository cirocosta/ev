package repo

import (
	"os"
	"path/filepath"
	"testing"
)

func TestNormalize(t *testing.T) {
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
		if got := Normalize(url); got != want {
			t.Errorf("Normalize(%q) = %q, want %q", url, got, want)
		}
	}
}

// TestKeyWalksUpToTheWorkTree names a subdirectory by its checkout's
// origin and a directory outside any checkout by nothing.
func TestKeyWalksUpToTheWorkTree(t *testing.T) {
	dir := t.TempDir()
	config := "[remote \"origin\"]\n\turl = git@github.com:c/a.git\n"
	if err := os.MkdirAll(filepath.Join(dir, "a/.git"), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir, "a/.git/config"), []byte(config), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(dir, "a/internal/x"), 0o755); err != nil {
		t.Fatal(err)
	}
	if got := Key(filepath.Join(dir, "a/internal/x")); got != "github.com/c/a" {
		t.Fatalf("Key(subdirectory) = %q", got)
	}
	if got := Key(dir); got != "" {
		t.Fatalf("Key(outside) = %q", got)
	}
}
