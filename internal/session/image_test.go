package session

import (
	"bytes"
	"os"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/skill"
)

func TestImageReadOnlyWorkspaceAndCapturedSkill(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	location := writeSkill(t, t.TempDir(), "image", "before")
	s.mu.Lock()
	s.state.Session.Skills = []skill.Skill{{Path: location}}
	s.mu.Unlock()
	data := []byte("\x89PNG\r\n\x1a\n\xff\x00")
	for _, root := range []string{s.Info().Cwd, filepath.Dir(location)} {
		if err := os.WriteFile(filepath.Join(root, "image.png"), data, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	before := s.Info()
	got, err := s.Image("image.png")
	if err != nil || !bytes.Equal(got, data) {
		t.Fatalf("workspace: %x %v", got, err)
	}
	got, err = s.SkillImage(location, "image.png")
	if err != nil || !bytes.Equal(got, data) {
		t.Fatalf("skill: %x %v", got, err)
	}
	if s.Info().Controller != before.Controller {
		t.Fatal("image changed control")
	}
	if _, err := s.ReadFile("image.png"); err == nil {
		t.Fatal("text API accepted binary")
	}
	for _, scope := range []string{"", filepath.Dir(location), location + "/../SKILL.md"} {
		if _, err := s.SkillImage(scope, "image.png"); err == nil {
			t.Fatalf("accepted %q", scope)
		}
	}
	s.mu.Lock()
	s.state.Session.Discovery = &event.DiscoveryContext{Owner: "missing"}
	s.mu.Unlock()
	if _, err := s.Image("image.png"); err == nil {
		t.Fatal("unverified managed workspace accepted")
	}
	s.mu.Lock()
	s.state.Session.Discovery = nil
	s.mu.Unlock()
	if err := os.RemoveAll(h.dir); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Image("image.png"); err == nil {
		t.Fatal("removed workspace accepted")
	}
}
