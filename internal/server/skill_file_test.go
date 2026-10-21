package server

import (
	"encoding/json"
	"net/http"
	"net/url"
	"os"
	"path/filepath"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func skillFileHTTP(t *testing.T) (http.Handler, *session.Session, string) {
	t.Helper()
	manager, _ := newManager(t)
	root := t.TempDir()
	cwd := filepath.Join(root, "workspace")
	dir := filepath.Join(root, "skills", "editable")
	for _, path := range []string{cwd, dir} {
		if err := os.MkdirAll(path, 0o700); err != nil {
			t.Fatal(err)
		}
	}
	location := filepath.Join(dir, "SKILL.md")
	if err := os.WriteFile(
		location,
		[]byte("---\nname: editable\ndescription: editable skill\n---\nbefore"),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	canonical, err := filepath.EvalSymlinks(location)
	if err != nil {
		t.Fatal(err)
	}
	s, err := manager.Create(
		event.NewID(),
		cwd,
		os.Environ(),
		event.Settings{Model: "fake", Permissions: event.FullAccess},
		nil,
	)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("test")
	return Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, ""), s, canonical
}

func TestSkillFileHTTPQuery(t *testing.T) {
	h, s, location := skillFileHTTP(t)
	base := "/v1/sessions/" + s.Info().ID + "/skill"
	query := "?skill=" + url.QueryEscape(location)
	for _, route := range []string{"/file" + query + "&path=SKILL.md", "/files" + query + "&git=defer", "/files/status" + query} {
		response := get(h, base+route, "watcher")
		if response.Code != http.StatusOK {
			t.Fatalf("%s: %d %s", route, response.Code, response.Body)
		}
	}
	checkSkillHTTPSave(t, h, s, base, query, location)
}

func checkSkillHTTPSave(
	t *testing.T,
	h http.Handler,
	s *session.Session,
	base, query, location string,
) {
	t.Helper()
	response := get(h, base+"/file"+query+"&path=SKILL.md", "watcher")
	var file session.File
	if err := json.NewDecoder(response.Body).Decode(&file); err != nil {
		t.Fatal(err)
	}
	file.Content = "after"
	s.Claim("other")
	if response := post(t, h, base+"/file"+query, file); response.Code != http.StatusConflict {
		t.Fatalf("control: %d %s", response.Code, response.Body)
	}
	s.Claim("test")
	if response := post(t, h, base+"/file"+query, file); response.Code != http.StatusOK {
		t.Fatalf("save: %d %s", response.Code, response.Body)
	}
	if response := post(t, h, base+"/file"+query, file); response.Code != http.StatusConflict {
		t.Fatalf("conflict: %d %s", response.Code, response.Body)
	}
	data, err := os.ReadFile(location)
	if err != nil || string(data) != "after" {
		t.Fatalf("saved %q: %v", data, err)
	}
}

func TestSkillFileHTTPRejectsUncapturedRoots(t *testing.T) {
	h, s, location := skillFileHTTP(t)
	base := "/v1/sessions/" + s.Info().ID + "/skill"
	for _, scope := range []string{"", filepath.Dir(location), location + "/../SKILL.md"} {
		query := "?skill=" + url.QueryEscape(scope)
		for _, route := range []string{"/file", "/files", "/files/status"} {
			if response := get(
				h,
				base+route+query+"&path=SKILL.md",
				"watcher",
			); response.Code == http.StatusOK {
				t.Fatalf("accepted %s scope %q", route, scope)
			}
		}
		if response := post(
			t,
			h,
			base+"/file"+query,
			session.File{Path: "SKILL.md"},
		); response.Code == http.StatusOK {
			t.Fatalf("save accepted scope %q", scope)
		}
	}
	// workspace routes ignore a skill: only skill routes leave the cwd.
	for _, query := range []string{"", "&skill=" + url.QueryEscape(location)} {
		if response := get(
			h,
			"/v1/sessions/"+s.Info().ID+"/file?path=SKILL.md"+query,
			"watcher",
		); response.Code == http.StatusOK {
			t.Fatalf("workspace route read outside cwd with %q", query)
		}
	}
}

func TestSkillFileHTTPRequiresSkill(t *testing.T) {
	h, s, _ := skillFileHTTP(t)
	base := "/v1/sessions/" + s.Info().ID + "/skill"
	for _, query := range []string{"", "?skill="} {
		for _, route := range []string{"/file", "/files", "/files/status"} {
			if response := get(
				h,
				base+route+query,
				"watcher",
			); response.Code != http.StatusBadRequest {
				t.Fatalf("%s%s: %d %s", route, query, response.Code, response.Body)
			}
		}
		if response := post(
			t,
			h,
			base+"/file"+query,
			session.File{Path: "SKILL.md"},
		); response.Code != http.StatusBadRequest {
			t.Fatalf("save%s: %d %s", query, response.Code, response.Body)
		}
	}
}
