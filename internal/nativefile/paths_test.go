package nativefile

import (
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"testing"
)

func TestAllPathsInRepositoryAndPlainDirectory(t *testing.T) {
	root := t.TempDir()
	for _, f := range []string{"a.go", "dir/b.go", ".hidden/c", "ignored.log"} {
		p := filepath.Join(root, f)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, nil, 0o644); err != nil {
			t.Fatal(err)
		}
	}
	plain, err := AllPaths(root)
	if err != nil {
		t.Fatal(err)
	}
	slices.Sort(plain.Files)
	if !slices.Equal(plain.Files, []string{"a.go", "dir/b.go", "ignored.log"}) {
		t.Fatalf("plain = %q", plain.Files)
	}
	if err := os.WriteFile(
		filepath.Join(root, ".gitignore"),
		[]byte("*.log\n"),
		0o644,
	); err != nil {
		t.Fatal(err)
	}
	if out, err := exec.Command("git", "-C", root, "init", "-q").CombinedOutput(); err != nil {
		t.Skip(string(out))
	}
	repo, err := AllPaths(root)
	if err != nil {
		t.Fatal(err)
	}
	slices.Sort(repo.Files)
	// git knows .hidden and .gitignore, and leaves the ignored log out.
	if !slices.Equal(repo.Files, []string{".gitignore", ".hidden/c", "a.go", "dir/b.go"}) {
		t.Fatalf("repo = %q", repo.Files)
	}
}
