package server

import (
	"encoding/json"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestProjectManagementEndpoints(t *testing.T) {
	h := routes(Config{ProjectSettings: filepath.Join(t.TempDir(), "settings.json")}, true)
	definition := `{"repository":"https://example.com/org/repo.git","base_branch":"main"}`
	repository := t.TempDir()
	if err := os.Mkdir(filepath.Join(repository, ".git"), 0o700); err != nil {
		t.Fatal(err)
	}
	local := `{"repository":"` + repository + `","base_branch":"next"}`
	missing := `{"repository":"` + filepath.Join(repository, "missing") + `","base_branch":"next"}`
	tests := []struct {
		method, body string
		status       int
	}{
		{"PUT", `{"definition":` + definition + `,"previous":null}`, 200},
		{"PUT", `{"definition":` + definition + `,"previous":null}`, 409},
		{"PUT", `{"definition":` + missing + `,"previous":` + definition + `}`, 400},
		{"PUT", `{"definition":` + local + `,"previous":` + definition + `}`, 200},
		{"PUT", `{"definition":` + definition + `,"previous":` + definition + `}`, 409},
		{"DELETE", `{"previous":` + definition + `}`, 409},
		{"DELETE", `{"previous":` + local + `}`, 200},
	}
	for _, tt := range tests {
		t.Run(tt.method+tt.body, func(t *testing.T) {
			w := httptest.NewRecorder()
			h.ServeHTTP(
				w,
				httptest.NewRequest(tt.method, "/v1/projects/sample", strings.NewReader(tt.body)),
			)
			if w.Code != tt.status {
				t.Fatalf("got %d: %s; want %d", w.Code, w.Body, tt.status)
			}
		})
	}
}

func TestProjectManagementInvalidRequests(t *testing.T) {
	h := routes(Config{ProjectSettings: filepath.Join(t.TempDir(), "settings.json")}, true)
	for _, body := range []string{`{}`, `null`, `{"previous":null}`, `{"previous":{}}`, `{"previous":null,"unknown":1}`, `{"previous":null} {}`, `{"previous":null,"previous":null}`, strings.Repeat("x", 65537)} {
		t.Run(body[:min(len(body), 80)], func(t *testing.T) {
			w := httptest.NewRecorder()
			h.ServeHTTP(
				w,
				httptest.NewRequest("DELETE", "/v1/projects/sample", strings.NewReader(body)),
			)
			if w.Code != 400 {
				t.Fatalf("got %d: %s", w.Code, w.Body)
			}
		})
	}
}

func TestProjectManagementCapabilities(t *testing.T) {
	for _, configured := range []bool{false, true} {
		config := Config{}
		if configured {
			config.ProjectSettings = filepath.Join(t.TempDir(), "settings.json")
		}
		h := routes(config, true)
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("GET", "/v1/info", nil))
		var info Info
		if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
			t.Fatal(err)
		}
		if slices.Contains(info.Capabilities, "project-management") != configured {
			t.Fatalf("capabilities: %v", info.Capabilities)
		}
		if !configured {
			w = httptest.NewRecorder()
			h.ServeHTTP(
				w,
				httptest.NewRequest("PUT", "/v1/projects/sample", strings.NewReader(`{}`)),
			)
			if w.Code != 404 {
				t.Fatalf("unsupported mutation: %d", w.Code)
			}
		}
	}
}

func TestProjectManagementRemovalPreservesSession(t *testing.T) {
	manager, _ := newManager(t)
	cwd := t.TempDir()
	note := filepath.Join(cwd, "note")
	if err := os.WriteFile(note, []byte("keep"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := os.Mkdir(filepath.Join(cwd, ".git"), 0o700); err != nil {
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
	h := routes(
		Config{Sessions: manager, ProjectSettings: filepath.Join(t.TempDir(), "settings.json")},
		true,
	)
	definition := `{"repository":` + strconv.Quote(cwd) + `,"base_branch":"main"}`
	for _, request := range []struct{ method, body string }{
		{"PUT", `{"definition":` + definition + `,"previous":null}`},
		{"DELETE", `{"previous":` + definition + `}`},
	} {
		w := httptest.NewRecorder()
		h.ServeHTTP(
			w,
			httptest.NewRequest(
				request.method,
				"/v1/projects/sample",
				strings.NewReader(request.body),
			),
		)
		if w.Code != 200 {
			t.Fatalf("%s: %d %s", request.method, w.Code, w.Body)
		}
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, httptest.NewRequest("GET", "/v1/sessions", nil))
	if w.Code != 200 || !strings.Contains(w.Body.String(), s.Info().ID) {
		t.Fatalf("session lost: %d %s", w.Code, w.Body)
	}
	data, err := os.ReadFile(note)
	if err != nil || string(data) != "keep" {
		t.Fatalf("workspace file changed: %q %v", data, err)
	}
}

func TestProjectManagementInvalidDefinitions(t *testing.T) {
	h := routes(Config{ProjectSettings: filepath.Join(t.TempDir(), "settings.json")}, true)
	for _, definition := range []string{
		`null`, `{}`, `{"repository":"relative","base_branch":"main"}`,
		`{"repository":"/tmp/repo","base_branch":"refs/heads/main"}`,
		`{"repository":"https://user:secret@example.com/repo","base_branch":"main"}`,
		`{"repository":"/tmp/repo","base_branch":"main","extra":true}`,
		`{"repository":"/tmp/repo","repository":"/tmp/other","base_branch":"main"}`,
		`{"repository":"/` + strings.Repeat("x", 8192) + `","base_branch":"main"}`,
	} {
		t.Run(definition[:min(len(definition), 80)], func(t *testing.T) {
			w := httptest.NewRecorder()
			h.ServeHTTP(
				w,
				httptest.NewRequest(
					"PUT",
					"/v1/projects/sample",
					strings.NewReader(`{"definition":`+definition+`,"previous":null}`),
				),
			)
			if w.Code != 400 {
				t.Fatalf("invalid definition: %d %s", w.Code, w.Body)
			}
		})
	}
}
