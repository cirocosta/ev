package session

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/nativefile"
	"github.com/cirocosta/ev/internal/skill"
)

func TestSkillFilesOutsideWorkspace(t *testing.T) {
	h := newHarness(t)
	location := writeSkill(t, t.TempDir(), "editable", "before")
	s := h.create(event.FullAccess)
	s.mu.Lock()
	s.state.Session.Skills = []skill.Skill{{Path: location}}
	s.mu.Unlock()
	opened, err := s.ReadSkillFile(location, "SKILL.md")
	if err != nil || opened.Content != "before" {
		t.Fatalf("read: %+v %v", opened, err)
	}
	listing, err := s.ListSkillFiles(location, "", true)
	if err != nil || len(listing.Entries) != 1 || listing.Entries[0].Name != "SKILL.md" {
		t.Fatalf("skill listing: %+v %v", listing, err)
	}
	if err := os.Mkdir(filepath.Join(filepath.Dir(location), "resources"), 0o700); err != nil {
		t.Fatal(err)
	}
	if _, err := s.SkillFileStatus(location, "resources"); err != nil {
		t.Fatal(err)
	}
	checkSkillSave(t, s, location, opened)
}

func checkSkillSave(t *testing.T, s *Session, location string, opened File) {
	t.Helper()
	s.Claim("owner")
	opened.Content = "after"
	if _, err := s.SaveSkillFile("watcher", location, opened); !errors.Is(err, ErrNotController) {
		t.Fatalf("control: %v", err)
	}
	if _, err := s.SaveSkillFile("owner", location, opened); err != nil {
		t.Fatal(err)
	}
	if _, err := s.SaveSkillFile("owner", location, opened); !errors.Is(err, ErrConflict) {
		t.Fatalf("conflict: %v", err)
	}
	s.mu.Lock()
	touched := s.state.Touched(location)
	facts := s.events[len(s.events)-1].FileEdit.Edit
	if facts.Path != location {
		t.Errorf("journal path: %q", facts.Path)
	}
	s.state.Turn = event.NewID()
	s.mu.Unlock()
	if !touched {
		t.Fatal("journal did not record actual skill path")
	}
	if _, err := s.SaveSkillFile("owner", location, opened); !errors.Is(err, ErrBusy) {
		t.Fatalf("busy: %v", err)
	}
	s.mu.Lock()
	s.state.Turn = ""
	s.mu.Unlock()
}

func TestSkillFilesRejectUnsafeScopeAndPaths(t *testing.T) {
	h := newHarness(t)
	location := writeSkill(t, t.TempDir(), "editable", "before")
	s := h.create(event.FullAccess)
	s.mu.Lock()
	s.state.Session.Skills = []skill.Skill{{Path: location}}
	s.mu.Unlock()
	s.Claim("owner")
	if err := os.Symlink(location, filepath.Join(filepath.Dir(location), "link")); err != nil {
		t.Fatal(err)
	}
	if err := os.Link(location, filepath.Join(filepath.Dir(location), "hard")); err != nil {
		t.Fatal(err)
	}
	checkSkillScopes(t, s, location, h.dir)
	checkSkillPaths(t, s, location)
}

func checkSkillScopes(t *testing.T, s *Session, location, cwd string) {
	t.Helper()
	for _, scope := range []string{"", filepath.Dir(location), location + "/../SKILL.md", filepath.Join(cwd, "SKILL.md")} {
		if _, err := s.ReadSkillFile(scope, "SKILL.md"); err == nil {
			t.Fatalf("read scope accepted: %q", scope)
		}
		if _, err := s.ListSkillFiles(scope, "", true); err == nil {
			t.Fatalf("list scope accepted: %q", scope)
		}
		if _, err := s.SkillFileStatus(scope, ""); err == nil {
			t.Fatalf("status scope accepted: %q", scope)
		}
		if _, err := s.SaveSkillFile("owner", scope, File{Path: "SKILL.md"}); err == nil {
			t.Fatalf("save scope accepted: %q", scope)
		}
	}
}

func checkSkillPaths(t *testing.T, s *Session, location string) {
	t.Helper()
	for _, path := range []string{"../SKILL.md", location, "link", "hard", ".git/config"} {
		if _, err := s.ReadSkillFile(location, path); err == nil {
			t.Fatalf("read path accepted: %q", path)
		}
		if _, err := s.SaveSkillFile("owner", location, File{Path: path}); err == nil {
			t.Fatalf("save path accepted: %q", path)
		}
	}
	for _, path := range []string{"..", filepath.Dir(location), "link"} {
		if _, err := s.ListSkillFiles(location, path, true); err == nil {
			t.Fatalf("list path accepted: %q", path)
		}
		if _, err := s.SkillFileStatus(location, path); err == nil {
			t.Fatalf("status path accepted: %q", path)
		}
	}
}

func TestSkillFilesRetainNativeLimits(t *testing.T) {
	h := newHarness(t)
	location := writeSkill(t, t.TempDir(), "editable", "before")
	s := h.create(event.FullAccess)
	s.mu.Lock()
	s.state.Session.Skills = []skill.Skill{{Path: location}}
	s.mu.Unlock()
	opened, err := s.ReadSkillFile(location, "SKILL.md")
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("owner")
	opened.Content = strings.Repeat("a", nativefile.MaxSize+1)
	if _, err := s.SaveSkillFile("owner", location, opened); err == nil {
		t.Fatal("oversized save accepted")
	}
	if err := os.WriteFile(location, []byte(opened.Content), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := s.ReadSkillFile(location, "SKILL.md"); err == nil {
		t.Fatal("oversized read accepted")
	}
}

func TestSkillFilesRejectReplacedRoot(t *testing.T) {
	for _, ancestor := range []bool{false, true} {
		name := "root"
		if ancestor {
			name = "ancestor"
		}
		t.Run(name, func(t *testing.T) {
			h := newHarness(t)
			location := writeSkill(t, t.TempDir(), "editable", "before")
			s := h.create(event.FullAccess)
			s.mu.Lock()
			s.state.Session.Skills = []skill.Skill{{Path: location}}
			s.mu.Unlock()
			s.Claim("owner")
			opened, err := s.ReadSkillFile(location, "SKILL.md")
			if err != nil {
				t.Fatal(err)
			}
			root := filepath.Dir(location)
			if ancestor {
				root = filepath.Dir(root)
			}
			if err := os.Rename(root, root+"-moved"); err != nil {
				t.Fatal(err)
			}
			// even an alias to the original directory must not expand the scope.
			if err := os.Symlink(root+"-moved", root); err != nil {
				t.Fatal(err)
			}
			if _, err := s.ReadSkillFile(location, "SKILL.md"); err == nil {
				t.Error("read accepted replaced root")
			}
			if _, err := s.ListSkillFiles(location, "", true); err == nil {
				t.Error("list accepted replaced root")
			}
			if _, err := s.SkillFileStatus(location, ""); err == nil {
				t.Error("status accepted replaced root")
			}
			opened.Content = "after"
			if _, err := s.SaveSkillFile("owner", location, opened); err == nil {
				t.Error("save accepted replaced root")
			}
			data, err := os.ReadFile(location)
			if err != nil || string(data) != "before" {
				t.Errorf("replaced root modified: %q, %v", data, err)
			}
		})
	}
}

func TestSkillFilesRejectConfinedResourceSymlinks(t *testing.T) {
	h := newHarness(t)
	location := writeSkill(t, t.TempDir(), "editable", "before")
	catalog := []skill.Skill{{Path: location}}
	s := h.create(event.FullAccess)
	s.mu.Lock()
	s.state.Session.Skills = catalog
	s.mu.Unlock()
	s.Claim("owner")
	root := filepath.Dir(location)
	if err := os.Mkdir(filepath.Join(root, "resources"), 0o700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(
		filepath.Join(root, "resources", "note"),
		[]byte("resource"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	for link, target := range map[string]string{"file-link": "resources/note", "dir-link": "resources"} {
		if err := os.Symlink(target, filepath.Join(root, link)); err != nil {
			t.Fatal(err)
		}
	}
	for _, path := range []string{"file-link", "dir-link/note"} {
		if content, err := skill.Read(
			catalog,
			location,
			path,
		); err != nil ||
			content != "resource" {
			t.Fatalf("loader confined link %q: %q, %v", path, content, err)
		}
		if _, err := s.ReadSkillFile(location, path); err == nil {
			t.Errorf("editor read accepted symlink: %q", path)
		}
		if _, err := s.SaveSkillFile(
			"owner",
			location,
			File{Path: path, Content: "changed"},
		); err == nil {
			t.Errorf("editor save accepted symlink: %q", path)
		}
	}
	if _, err := s.ListSkillFiles(location, "dir-link", true); err == nil {
		t.Error("list accepted directory symlink")
	}
	if _, err := s.SkillFileStatus(location, "dir-link"); err == nil {
		t.Error("status accepted directory symlink")
	}
}
