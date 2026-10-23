package client

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/sdk/go/api"
)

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
	request := api.ProjectCreateRequest{
		ProjectRequest: api.ProjectRequest{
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
