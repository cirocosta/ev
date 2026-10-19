package client

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func TestProjectStreamFailuresAndDowngrade(t *testing.T) {
	for _, tc := range []struct {
		name, body       string
		supported, stall bool
	}{
		{name: "downgrade"},
		{name: "lost result", supported: true},
		{name: "truncated", supported: true, body: `{"type":"result"`},
		{name: "oversize", supported: true, body: strings.Repeat("x", 257<<10)},
		{name: "semantic", supported: true, body: "{\"type\":\"error\",\"message\":\"target changed\"}\n"},
		{name: "cancel", supported: true, stall: true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			posts := 0
			ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				if r.URL.Path == "/v1/info" {
					caps := []string{}
					if tc.supported {
						caps = append(caps, "projects")
					}
					_ = json.NewEncoder(w).Encode(server.Info{API: server.API, Capabilities: caps})
					return
				}
				posts++
				w.WriteHeader(200)
				w.(http.Flusher).Flush()
				if tc.stall {
					<-r.Context().Done()
					return
				}
				_, _ = fmt.Fprint(w, tc.body)
			}))
			defer ts.Close()
			c, err := Remote(ts.URL, "", "test")
			if err != nil {
				t.Fatal(err)
			}
			ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
			defer cancel()
			_, err = c.CreateProject(ctx, server.ProjectCreateRequest{}, nil)
			if err == nil {
				t.Fatal("accepted missing terminal result")
			}
			if !tc.supported && posts != 0 {
				t.Fatal("old server received project POST")
			}
			if tc.supported && posts != 1 {
				t.Fatalf("semantic/transport error retried: %d", posts)
			}
		})
	}
}

func TestProjectStreamProgressAndResult(t *testing.T) {
	id := strings.Repeat("a", 32)
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		enc := json.NewEncoder(w)
		if r.URL.Path == "/v1/info" {
			_ = enc.Encode(server.Info{API: server.API, Capabilities: []string{"projects"}})
			return
		}
		_ = enc.Encode(server.ProjectFrame{Type: "progress", Message: "working"})
		_ = enc.Encode(server.ProjectFrame{Type: "heartbeat"})
		_ = enc.Encode(
			server.ProjectFrame{
				Type: "result",
				Result: &session.Info{
					ID:  id,
					Cwd: "/workspace",
					Workspace: &event.WorkspaceIntent{
						ID:           id,
						Path:         "/workspace",
						Repository:   "github.com/test/repo",
						EndpointHash: "pinned",
					},
					Provisioning: &event.WorkspaceState{
						Ready:  true,
						Commit: strings.Repeat("c", 40),
					},
				},
			},
		)
	}))
	defer ts.Close()
	c, _ := Remote(ts.URL, "", "test")
	request := server.ProjectCreateRequest{ProjectRequest: session.ProjectRequest{
		ID: id, Repository: "github.com/test/repo", EndpointHash: "pinned",
	}}
	frames := 0
	got, err := c.CreateProject(
		context.Background(),
		request,
		func(server.ProjectFrame) { frames++ },
	)
	if err != nil || got.ID != id || frames != 2 {
		t.Fatalf("result=%+v frames=%d err=%v", got, frames, err)
	}
}

func TestProjectStreamRequiresCompleteFrame(t *testing.T) {
	id := strings.Repeat("a", 32)
	body := fmt.Sprintf(`{"type":"result","result":{"id":%q}}`, id)
	_, err := readProjectStream(io.NopCloser(strings.NewReader(body)), id, nil)
	if err == nil {
		t.Fatal("accepted unterminated terminal frame")
	}
}

func TestProjectLostResultRetryUsesPinnedRequest(t *testing.T) {
	root := t.TempDir()
	origin := filepath.Join(root, "origin")
	for _, args := range [][]string{{"init", "-q", "-b", "main", origin}, {"-C", origin, "-c", "user.name=test", "-c", "user.email=test@example.com", "commit", "--allow-empty", "-qm", "initial"}} {
		if out, err := exec.Command("git", args...).CombinedOutput(); err != nil {
			t.Fatalf("git: %v %s", err, out)
		}
	}
	definition := project.Definition{Repository: origin, BaseBranch: "main"}
	settings := filepath.Join(root, "settings.json")
	data, _ := json.Marshal(
		map[string]any{"projects": map[string]project.Definition{"test": definition}},
	)
	if err := os.WriteFile(settings, data, 0o600); err != nil {
		t.Fatal(err)
	}
	provisioner, err := project.NewProvisioner(filepath.Join(root, "managed"))
	if err != nil {
		t.Fatal(err)
	}
	manager, err := session.NewManager(
		session.Deps{
			Dir:             filepath.Join(root, "sessions"),
			Projects:        provisioner,
			ProjectSettings: settings,
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = manager.Shutdown() }()
	handler := server.Handler(server.Config{Sessions: manager, ProjectSettings: settings}, true, "")
	lost := true
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/project-sessions" || !lost {
			handler.ServeHTTP(w, r)
			return
		}
		lost = false
		recorder := httptest.NewRecorder()
		handler.ServeHTTP(recorder, r)
		if !strings.Contains(recorder.Body.String(), `"type":"result"`) {
			t.Errorf("no completed server result: %s", recorder.Body)
		}
		_, _ = fmt.Fprintln(w, `{"type":"progress","message":"response lost after durable ready"}`)
	}))
	defer ts.Close()
	c, _ := Remote(ts.URL, "", "test")
	request := server.ProjectCreateRequest{
		ProjectRequest: session.ProjectRequest{
			ID:           strings.Repeat("b", 32),
			Alias:        "test",
			EndpointHash: definition.EndpointHash(),
			Repository:   definition.Identity(),
		},
	}
	if _, err = c.CreateProject(
		context.Background(),
		request,
		nil,
	); err == nil ||
		!strings.Contains(err.Error(), "ambiguous") {
		t.Fatalf("lost response: %v", err)
	}
	before, err := manager.Describe(request.ID)
	if err != nil {
		t.Fatal(err)
	}
	if err = os.WriteFile(settings, []byte("broken settings"), 0o600); err != nil {
		t.Fatal(err)
	}
	after, err := c.CreateProject(context.Background(), request, nil)
	if err != nil || after.Cwd != before.Cwd ||
		after.Provisioning.Commit != before.Provisioning.Commit {
		t.Fatalf("retry=%+v err=%v", after, err)
	}
}

func TestProjectCatalogDoesNotProbeUnsupportedServer(t *testing.T) {
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/info" {
			t.Errorf("unsupported server probed: %s", r.URL.Path)
		}
		_ = json.NewEncoder(w).Encode(server.Info{API: server.API})
	}))
	defer ts.Close()
	c, _ := Remote(ts.URL, "", "test")
	if _, err := c.Projects(context.Background()); err == nil {
		t.Fatal("missing capability accepted")
	}
	if _, err := c.Project(context.Background(), "test"); err == nil {
		t.Fatal("missing capability accepted")
	}
}

func TestProjectResultRequiresReadyBinding(t *testing.T) {
	id := strings.Repeat("a", 32)
	_, _, err := projectOutcome(
		server.ProjectFrame{Type: "result", Result: &session.Info{ID: id}},
		id,
	)
	if err == nil {
		t.Fatal("accepted result without workspace binding")
	}
}

func TestProjectResultRejectsDifferentTarget(t *testing.T) {
	request := server.ProjectCreateRequest{ProjectRequest: session.ProjectRequest{
		ID: strings.Repeat("a", 32), Repository: "github.com/test/repo", EndpointHash: "pinned",
	}}
	for _, field := range []string{"repository", "endpoint"} {
		t.Run(field, func(t *testing.T) {
			workspace := event.WorkspaceIntent{
				ID: request.ID, Path: "/workspace",
				Repository: request.Repository, EndpointHash: request.EndpointHash,
			}
			if field == "repository" {
				workspace.Repository = "github.com/other/repo"
			} else {
				workspace.EndpointHash = "other"
			}
			ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				enc := json.NewEncoder(w)
				if r.URL.Path == "/v1/info" {
					_ = enc.Encode(server.Info{API: server.API, Capabilities: []string{"projects"}})
					return
				}
				_ = enc.Encode(server.ProjectFrame{Type: "result", Result: &session.Info{
					ID:        request.ID,
					Cwd:       workspace.Path,
					Workspace: &workspace,
					Provisioning: &event.WorkspaceState{
						Ready:  true,
						Commit: strings.Repeat("c", 40),
					},
				}})
			}))
			defer ts.Close()
			c, err := Remote(ts.URL, "", "test")
			if err != nil {
				t.Fatal(err)
			}
			if _, err := c.CreateProject(context.Background(), request, nil); err == nil {
				t.Fatal("accepted project result for a different pinned target")
			}
		})
	}
}
