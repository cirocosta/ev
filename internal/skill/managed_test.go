package skill

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestDiscoverManagedBoundary(t *testing.T) {
	root := t.TempDir()
	work := filepath.Join(root, "work")
	config := filepath.Join(root, "config")
	for _, dir := range []string{filepath.Join(root, "skills", "poison"), filepath.Join(work, "skills", "local"), filepath.Join(config, "skills", "global")} {
		if err := os.MkdirAll(dir, 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(dir, "SKILL.md"), []byte("safe"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	outside := filepath.Join(root, "outside")
	if err := os.WriteFile(outside, []byte("---\nunterminated secret"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(
		outside,
		filepath.Join(work, "skills", "local", "SKILL.md.escape"),
	); err != nil {
		t.Fatal(err)
	}
	escape := filepath.Join(work, ".ev", "skills", "escape")
	if err := os.MkdirAll(escape, 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(outside, filepath.Join(escape, "SKILL.md")); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(work, ".agents"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(
		filepath.Join(root, "skills"),
		filepath.Join(work, ".agents", "skills"),
	); err != nil {
		t.Fatal(err)
	}
	catalog, warnings := DiscoverManaged(work, config)
	if len(catalog) != 2 {
		t.Fatalf("catalog: %+v", catalog)
	}
	for _, s := range catalog {
		if s.Name != "local" && s.Name != "global" {
			t.Fatalf("escaped boundary: %+v", s)
		}
	}
	// Rejected paths must not leak parser warnings from external contents.
	for _, warning := range warnings {
		if !strings.HasSuffix(
			warning,
			"repository skill escapes the workspace; remove the symlink",
		) {
			t.Fatalf("unexpected warning: %s", warning)
		}
	}
}
