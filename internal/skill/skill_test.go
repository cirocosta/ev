package skill

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"testing"
)

func write(t *testing.T, root, name, body string) string {
	t.Helper()
	path := filepath.Join(root, name, "SKILL.md")
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestDiscoveryRootsAndMetadata(t *testing.T) {
	home := t.TempDir()
	cwd := filepath.Join(home, "project", "nested")
	if err := os.MkdirAll(cwd, 0o700); err != nil {
		t.Fatal(err)
	}
	config := filepath.Join(home, "config")
	write(t, filepath.Join(config, "skills"), "native", "NATIVE")
	write(t, filepath.Join(home, ".codex", "skills"), "excluded", "HOME_COMPAT")
	for _, dir := range []string{".ev", ".gx", ".agents", ".codex", ".claude", ".opencode", ".claw", ".fx", ""} {
		write(
			t,
			filepath.Join(home, "project", dir, "skills"),
			"review",
			"---\nname: reviewer\ndescription: >-\n  Review changed\n  code.\n---\nBODY",
		)
	}
	write(t, filepath.Join(cwd, "skills"), "fallback", "NO_HEADER")
	write(t, filepath.Join(cwd, "skills"), "broken", "---\nname: [\n---\n")
	write(t, filepath.Join(cwd, "skills"), "unterminated", "---\nname: bad\n")
	write(t, filepath.Join(cwd, "skills"), "node_modules/ignored", "IGNORE")
	write(t, filepath.Join(cwd, "skills"), "a/b/c/d/e", "TOO_DEEP")
	if err := os.MkdirAll(filepath.Join(cwd, ".ev"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(
		filepath.Join(config, "skills"),
		filepath.Join(cwd, ".ev", "skills"),
	); err != nil {
		t.Fatal(err)
	}
	catalog, warnings := Discover(cwd, home, config)
	if len(catalog) != 11 || len(warnings) != 2 {
		t.Fatalf("catalog=%+v warnings=%v", catalog, warnings)
	}
	for _, entry := range catalog {
		if entry.Name == "reviewer" && entry.Description != "Review changed code." {
			t.Fatalf("metadata: %+v", entry)
		}
	}
	if _, err := Mentioned(catalog, "$reviewer"); err == nil {
		t.Fatal("duplicate name accepted")
	}
}

func TestReadResourceBoundaryAndLimits(t *testing.T) {
	root := t.TempDir()
	path := write(t, root, "review", "BODY")
	catalog := []Skill{{Name: "review", Path: path}}
	dir := filepath.Dir(path)
	if err := os.WriteFile(filepath.Join(dir, "rules.md"), []byte("RULES"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(root, "outside"), []byte("SECRET"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Symlink(filepath.Join(root, "outside"), filepath.Join(dir, "escape")); err != nil {
		t.Fatal(err)
	}
	if err := syscall.Mkfifo(filepath.Join(dir, "fifo"), 0o600); err != nil {
		t.Fatal(err)
	}
	for _, resource := range []string{"rules.md", "SKILL.md"} {
		if _, err := Read(catalog, path, resource); err != nil {
			t.Fatal(err)
		}
	}
	for _, resource := range []string{"../outside", filepath.Join(root, "outside"), "escape", "fifo", "."} {
		if text, err := Read(catalog, path, resource); err == nil {
			t.Fatalf("read %q: %q", resource, text)
		}
	}
	if _, err := Read(catalog, filepath.Join(root, "outside"), ""); err == nil {
		t.Fatal("accepted noncatalog location")
	}
	for _, body := range []string{strings.Repeat("x", MaxBytes+1), string([]byte{0xff})} {
		if err := os.WriteFile(path, []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
		if _, err := Read(catalog, path, ""); err == nil {
			t.Fatal("accepted invalid file")
		}
	}
}

func TestMentionsIgnoreVariablesAndDeduplicate(t *testing.T) {
	catalog := []Skill{{Name: "review", Path: "/review"}}
	for _, input := range []string{"$HOME", "x$review", "$$review", "$review_more", "$review-more"} {
		got, err := Mentioned(catalog, input)
		if err != nil || len(got) != 0 {
			t.Fatalf("%q: %v %v", input, got, err)
		}
	}
	got, err := Mentioned(catalog, "use $review and ($review)")
	if err != nil || len(got) != 1 {
		t.Fatalf("mentions: %v %v", got, err)
	}
	var input strings.Builder
	for i := range 17 {
		name := fmt.Sprintf("skill%d", i)
		catalog = append(catalog, Skill{Name: name, Path: "/" + name})
		fmt.Fprintf(&input, "$%s ", name)
	}
	if _, err := Mentioned(catalog, input.String()); err == nil {
		t.Fatal("accepted more than 16 skills")
	}
}
