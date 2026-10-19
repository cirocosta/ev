package cli

import (
	"context"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

func TestProjectFlagCompatibility(t *testing.T) {
	for _, tc := range []struct {
		command string
		args    []string
		valid   bool
	}{
		{"", []string{"--project=p", "prompt"}, true},
		{"", []string{"--cwd=/tmp", "prompt"}, true},
		{"", []string{"--base=main"}, false},
		{"", []string{"--project=p", "--cwd="}, false},
		{"", []string{"--project="}, false},
		{"ask", []string{"--project=p", "prompt"}, false},
		{"resume", []string{"--project=p", "id"}, false},
		{"sessions", []string{"--project=p"}, true},
		{"sessions", []string{"--project=p", "--base=main"}, false},
		{"", []string{"--project-retry=" + parentID, "--model=x"}, false},
	} {
		t.Run(tc.command+strings.Join(tc.args, " "), func(t *testing.T) {
			a := app{io: IO{Err: io.Discard}}
			var o options
			_, err := a.parse(tc.command, tc.args, &o, nil)
			if (err == nil) != tc.valid {
				t.Fatalf("valid=%v err=%v", tc.valid, err)
			}
		})
	}
}

func TestProjectImplicitAskRejectsBeforeConnection(t *testing.T) {
	a := app{io: IO{Err: io.Discard}}
	err := a.interactive(context.Background(), []string{"--project=p", "prompt"})
	if err == nil || !strings.Contains(err.Error(), "unsupported") {
		t.Fatalf("got %v", err)
	}
}

func TestSavedProjectRequestImmutableAndBounded(t *testing.T) {
	root := filepath.Join(t.TempDir(), "requests")
	request := server.ProjectCreateRequest{
		ProjectRequest: session.ProjectRequest{
			ID:       parentID,
			Alias:    "original",
			Settings: event.Settings{Model: "pinned"},
		},
		Env: []string{"SECRET=value"},
	}
	if err := saveProjectRequest(root, "remote", request); err != nil {
		t.Fatal(err)
	}
	request.Alias = "changed"
	if err := saveProjectRequest(root, "remote", request); err == nil {
		t.Fatal("overwrote retry input")
	}
	got, err := loadProjectRequest(root, parentID, "remote")
	if err != nil || got.Alias != "original" || got.Settings.Model != "pinned" ||
		len(got.Env) != 0 {
		t.Fatalf("%+v %v", got, err)
	}
	if _, err := loadProjectRequest(root, parentID, "other"); err == nil {
		t.Fatal("changed remote accepted")
	}
	other := filepath.Join(root, childID+".json")
	if err := os.Symlink(filepath.Join(root, parentID+".json"), other); err != nil {
		t.Fatal(err)
	}
	if _, err := loadProjectRequest(root, childID, "remote"); err == nil {
		t.Fatal("symlink accepted")
	}
	if err := os.Remove(other); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(other, []byte(strings.Repeat("x", 65<<10)), 0o600); err != nil {
		t.Fatal(err)
	}
	if _, err := loadProjectRequest(root, childID, "remote"); err == nil {
		t.Fatal("oversize accepted")
	}
}

func TestSavedProjectRequestPinsTransportEndpoint(t *testing.T) {
	root := filepath.Join(t.TempDir(), "requests")
	request := server.ProjectCreateRequest{ProjectRequest: session.ProjectRequest{ID: parentID}}
	if err := saveProjectRequest(root, "remote", request, "https://original.example"); err != nil {
		t.Fatal(err)
	}
	if _, err := loadProjectRequest(
		root,
		parentID,
		"remote",
		"https://changed.example",
	); err == nil {
		t.Fatal("retry accepted a changed transport endpoint")
	}
	if _, err := loadProjectRequest(
		root,
		parentID,
		"remote",
		"https://original.example",
	); err != nil {
		t.Fatal(err)
	}
}
