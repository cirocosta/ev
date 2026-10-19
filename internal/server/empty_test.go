package server

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/session"
)

func emptyHTTPConfig(t *testing.T) Config {
	t.Helper()
	root := t.TempDir()
	p, err := project.NewProvisioner(filepath.Join(root, "managed"))
	if err != nil {
		t.Fatal(err)
	}
	m, err := session.NewManager(session.Deps{Dir: filepath.Join(root, "sessions"), Projects: p})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	return Config{Sessions: m, Dir: root, EmptyWorkspaces: true}
}

func TestEmptyProjectStreamWithoutSettings(t *testing.T) {
	config := emptyHTTPConfig(t)
	h := routes(config, true)
	body := `{"empty":true,"id":"` + strings.Repeat("a", 32) + `"}`
	var cwd string
	for attempt := range 2 {
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("POST", "/v1/project-sessions", strings.NewReader(body)))
		if w.Code != http.StatusOK || w.Header().Get("Content-Type") != "application/x-ndjson" {
			t.Fatalf("attempt %d: %d %s", attempt, w.Code, w.Body)
		}
		decoder := json.NewDecoder(w.Body)
		var frames []ProjectFrame
		for {
			var frame ProjectFrame
			if err := decoder.Decode(&frame); err == io.EOF {
				break
			} else if err != nil {
				t.Fatal(err)
			}
			frames = append(frames, frame)
		}
		if len(frames) < 2 || frames[0].Type != "progress" {
			t.Fatalf("missing progress: %+v", frames)
		}
		last := frames[len(frames)-1]
		if last.Type != "result" || last.Result == nil {
			t.Fatalf("terminal frame: %+v", last)
		}
		info := last.Result
		if info.Workspace == nil || info.Workspace.Materialization != "empty-v1" ||
			info.Cwd == config.Dir ||
			info.Repo != "" ||
			info.Provisioning == nil ||
			!info.Provisioning.Ready {
			t.Fatalf("not a ready isolated empty workspace: %+v", info)
		}
		if attempt == 0 {
			cwd = info.Cwd
			entries, err := os.ReadDir(cwd)
			if err != nil || len(entries) != 0 {
				t.Fatalf("workspace not empty: %v %v", entries, err)
			}
			if err := os.WriteFile(
				filepath.Join(cwd, "keep"),
				[]byte("user data"),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
		} else if info.Cwd != cwd {
			t.Fatal("retry changed workspace")
		}
	}
	data, err := os.ReadFile(filepath.Join(cwd, "keep"))
	if err != nil || string(data) != "user data" {
		t.Fatalf("retry lost user data: %q %v", data, err)
	}
}

func TestEmptyProjectRejectsMixedFields(t *testing.T) {
	config := emptyHTTPConfig(t)
	h := routes(config, true)
	for _, field := range []string{`"alias":"sample"`, `"repository":"org/repo"`, `"endpoint_hash":"hash"`, `"base":"main"`, `"cwd":"/tmp"`, `"empty":"true"`} {
		t.Run(field, func(t *testing.T) {
			body := `{"empty":true,"id":"` + strings.Repeat("b", 32) + `",` + field + `}`
			w := httptest.NewRecorder()
			h.ServeHTTP(
				w,
				httptest.NewRequest("POST", "/v1/project-sessions", strings.NewReader(body)),
			)
			if w.Code != http.StatusBadRequest {
				t.Fatalf("mixed request: %d %s", w.Code, w.Body)
			}
			if len(config.Sessions.Loaded()) != 0 {
				t.Fatal("invalid request created a session")
			}
		})
	}
}

func TestProjectWithoutSettingsKeepsLegacyGate(t *testing.T) {
	h := routes(emptyHTTPConfig(t), true)
	for _, body := range []string{`{}`, `{"empty":false}`, `{"alias":"sample"}`} {
		w := httptest.NewRecorder()
		h.ServeHTTP(w, httptest.NewRequest("POST", "/v1/project-sessions", strings.NewReader(body)))
		if w.Code != http.StatusNotFound {
			t.Fatalf("legacy request: %d %s", w.Code, w.Body)
		}
	}
}

func TestEmptyProjectCapabilityAvailability(t *testing.T) {
	for _, settings := range []string{"", "unused"} {
		for _, available := range []bool{false, true} {
			config := emptyHTTPConfig(t)
			config.ProjectSettings = settings
			config.EmptyWorkspaces = available
			h := routes(config, true)
			w := httptest.NewRecorder()
			h.ServeHTTP(w, httptest.NewRequest("GET", "/v1/info", nil))
			var info Info
			if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
				t.Fatal(err)
			}
			found := false
			for _, capability := range info.Capabilities {
				found = found || capability == "empty-workspaces"
			}
			if found != available {
				t.Fatalf(
					"settings=%q available=%v capabilities=%v",
					settings,
					available,
					info.Capabilities,
				)
			}
			if !available {
				w = httptest.NewRecorder()
				h.ServeHTTP(
					w,
					httptest.NewRequest(
						"POST",
						"/v1/project-sessions",
						strings.NewReader(`{"empty":true,"id":"`+strings.Repeat("c", 32)+`"}`),
					),
				)
				if w.Code != http.StatusNotFound || len(config.Sessions.Loaded()) != 0 {
					t.Fatalf("unavailable empty accepted: %d %s", w.Code, w.Body)
				}
			}
		}
	}
}
