package subagent

import (
	"encoding/json"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/tool"
)

func TestSSHSubagentTargetKeepsRemoteExecutionBoundary(t *testing.T) {
	dir, err := os.MkdirTemp("/tmp", "ev-sub-ssh-")
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = os.RemoveAll(dir) }()
	localPath, remotePath := filepath.Join(dir, "local"), filepath.Join(dir, "remote")
	created := make(chan server.CreateRequest, 1)
	remote := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/v1/sessions" {
			_, _ = w.Write([]byte(`{}`))
			return
		}
		if r.Method == http.MethodGet {
			_ = json.NewEncoder(w).Encode([]session.Info{})
			return
		}
		var request server.CreateRequest
		if err := json.NewDecoder(r.Body).Decode(&request); err != nil {
			t.Error(err)
			w.WriteHeader(http.StatusBadRequest)
			return
		}
		created <- request
		_ = json.NewEncoder(w).Encode(session.Info{ID: request.ID, Parent: request.Parent})
	})
	local := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/info" {
			_ = json.NewEncoder(w).Encode(server.Info{API: server.API, Name: "local"})
			return
		}
		_ = json.NewEncoder(w).
			Encode([]server.Machine{{Name: "ssh:mini", Unix: remotePath, Online: true}})
	})
	for path, h := range map[string]http.Handler{localPath: local, remotePath: remote} {
		listener, err := net.Listen("unix", path)
		if err != nil {
			t.Fatal(err)
		}
		s := &http.Server{Handler: h, ReadHeaderTimeout: time.Second}
		go func() { _ = s.Serve(listener) }()
		t.Cleanup(func() { _ = s.Close() })
	}
	runner := New(localPath)
	call := newCall(t, "ssh")
	call.Env = []string{"SECRET=must-not-leave-parent"}
	call.Dir = "/local/parent"
	target, err := runner.target(
		t.Context(),
		call,
		tool.SubagentRequest{Machine: "ssh:mini", Cwd: "/remote/project"},
	)
	if err != nil {
		t.Fatal(err)
	}
	if !target.remote {
		t.Fatal("local Unix transport changed remote execution semantics")
	}
	if err := target.start(
		t.Context(),
		call,
		tool.SubagentRequest{Task: "task"},
		"child",
	); err != nil {
		t.Fatal(err)
	}
	request := <-created
	if len(request.Env) != 0 || request.Cwd != "/remote/project" || request.Parent == nil ||
		request.Parent.Machine != "local" {
		t.Fatalf("remote execution boundary: %+v", request)
	}
	if _, err := runner.target(
		t.Context(),
		call,
		tool.SubagentRequest{Machine: "mini"},
	); err == nil {
		t.Fatal("ambiguous bare shorthand accepted")
	}
	if _, err := runner.target(
		t.Context(),
		call,
		tool.SubagentRequest{Machine: "ssh:mini", Cwd: "relative"},
	); err == nil {
		t.Fatal("relative remote cwd accepted")
	}
}
