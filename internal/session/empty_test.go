package session

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
)

func TestEmptyCreateRetryRestartDiscoveryIsolation(t *testing.T) {
	m, deps, _, _ := managedManager(t)
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "test")
	if err != nil {
		t.Fatal(err)
	}
	m.deps.Memory = store
	deps.Memory = store
	// empty mode must not consult the project catalog.
	if err := os.WriteFile(deps.ProjectSettings, []byte("broken"), 0o600); err != nil {
		t.Fatal(err)
	}
	request := ProjectRequest{ID: strings.Repeat("c", 32), Empty: true}
	s, err := m.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	info := s.Info()
	entries, err := os.ReadDir(info.Cwd)
	if err != nil || len(entries) != 0 {
		t.Fatalf("not literally empty: %v %v", entries, err)
	}
	if s.Project() != "" || info.Repo != "" || info.Workspace.Materialization != "empty-v1" ||
		info.Provisioning.Commit != "" ||
		!info.Provisioning.Ready {
		t.Fatalf("bad empty binding: %+v", info)
	}
	if err := os.WriteFile(filepath.Join(info.Cwd, "user.txt"), []byte("keep"), 0o600); err != nil {
		t.Fatal(err)
	}
	projectGit(t, info.Cwd, "init")
	projectGit(t, info.Cwd, "remote", "add", "origin", "https://example.com/new.git")
	again, err := m.CreateProject(context.Background(), request, nil)
	if err != nil || again != s {
		t.Fatalf("retry: %v", err)
	}
	child, err := m.Create(strings.Repeat("d", 32), info.Cwd, nil, event.Settings{}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if child.Project() != "" || child.Info().Discovery == nil ||
		child.Info().Discovery.Repository != "" {
		t.Fatal("child lost empty context")
	}
	if err := child.verifyWorkspace(); err != nil {
		t.Fatal(err)
	}
	other, err := m.CreateProject(
		context.Background(),
		ProjectRequest{ID: strings.Repeat("e", 32), Empty: true},
		nil,
	)
	if err != nil {
		t.Fatal(err)
	}
	contents, err := os.ReadDir(other.Info().Cwd)
	if err != nil || len(contents) != 0 || other.Info().Cwd == info.Cwd {
		t.Fatal("workspaces not isolated")
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	resumed, err := restarted.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if resumed.Project() != "" {
		t.Fatal("initialized Git repository changed project-free memory scope")
	}
	if err := resumed.verifyWorkspace(); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(
		filepath.Join(info.Cwd, "user.txt"),
	); err != nil ||
		string(data) != "keep" {
		t.Fatal("retry discarded edits")
	}
	if _, err := os.Stat(filepath.Join(info.Cwd, ".git")); err != nil {
		t.Fatal("retry discarded initialized repository")
	}
}

func TestEmptyRejectsGitTargets(t *testing.T) {
	m, _, gitRequest, _ := managedManager(t)
	emptyBase := ""
	for _, r := range []ProjectRequest{
		{Empty: true, Alias: gitRequest.Alias},
		{Empty: true, Repository: gitRequest.Repository},
		{Empty: true, EndpointHash: gitRequest.EndpointHash},
		{Empty: true, Base: func() *string { v := "main"; return &v }()},
	} {
		r.ID = strings.Repeat("c", 32)
		if _, err := m.CreateProject(context.Background(), r, nil); err == nil {
			t.Fatalf("accepted mixed target: %+v", r)
		}
	}
	if _, err := m.CreateProject(
		context.Background(),
		ProjectRequest{ID: strings.Repeat("c", 32), Empty: true, Base: &emptyBase},
		nil,
	); err != nil {
		t.Fatal(err)
	}
}

func TestEmptyPendingRecoveryAfterPublication(t *testing.T) {
	m, deps, _, _ := managedManager(t)
	request := ProjectRequest{ID: strings.Repeat("c", 32), Empty: true}
	p, err := m.projectJournal(request)
	if err != nil {
		t.Fatal(err)
	}
	w := p.state.Session.Workspace
	if err := deps.Projects.Checkout(context.Background(), w, "", ""); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(w.Path, "work"), []byte("preserve"), 0o600); err != nil {
		t.Fatal(err)
	}
	if err := p.close(); err != nil {
		t.Fatal(err)
	}
	if err := m.Shutdown(); err != nil {
		t.Fatal(err)
	}
	restarted, err := NewManager(deps)
	if err != nil {
		t.Fatal(err)
	}
	defer func() { _ = restarted.Shutdown() }()
	s, err := restarted.CreateProject(context.Background(), request, nil)
	if err != nil {
		t.Fatal(err)
	}
	if !s.Info().Provisioning.Ready {
		t.Fatal("pending workspace not ready")
	}
	data, err := os.ReadFile(filepath.Join(w.Path, "work"))
	if err != nil || string(data) != "preserve" {
		t.Fatal("pending recovery lost edits")
	}
}
