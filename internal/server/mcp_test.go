package server

import (
	"context"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/mcp"
)

func TestMCPAuthority(t *testing.T) {
	dir, workspace := t.TempDir(), t.TempDir()
	c := mcp.Config{ProfileDir: dir, Workspace: workspace}
	if err := c.Save(
		context.Background(),
		"fixture",
		mcp.Server{
			Transport: "stdio",
			Command:   "must-never-launch",
			Env:       map[string]string{"SECRET": "literal-secret"},
		},
	); err != nil {
		t.Fatal(err)
	}
	entries, err := c.List(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	config := Config{MCPDir: dir, Dir: workspace}
	for _, test := range []struct {
		name, method, path, body, token string
		trusted                         bool
		status                          int
	}{
		{"remote list", "GET", "/v1/mcp", "", "token", false, 200},
		{"unauthenticated list", "GET", "/v1/mcp", "", "", false, 401},
		{"remote show", "GET", "/v1/mcp/fixture", "", "token", false, 403},
		{"remote probe", "GET", "/v1/mcp?connect=1", "", "token", false, 403},
		{"remote mutation", "POST", "/v1/mcp", `{"action":"remove","name":"fixture"}`, "token", false, 403},
		{"local show", "GET", "/v1/mcp/fixture", "", "", true, 200},
		{"strict mutation", "POST", "/v1/mcp", `{"action":"remove","name":"fixture"} {}`, "", true, 400},
	} {
		t.Run(test.name, func(t *testing.T) {
			r := httptest.NewRequest(test.method, test.path, strings.NewReader(test.body))
			if test.token != "" {
				r.Header.Set("Authorization", "Bearer "+test.token)
			}
			w := httptest.NewRecorder()
			Handler(config, test.trusted, "token").ServeHTTP(w, r)
			if w.Code != test.status {
				t.Fatalf("status %d: %s", w.Code, w.Body.String())
			}
			if !test.trusted && strings.Contains(w.Body.String(), "literal-secret") {
				t.Fatal("literal leaked")
			}
			// a fingerprint hashes literal values, which can be guessed offline.
			if !test.trusted && strings.Contains(w.Body.String(), entries[0].Fingerprint) {
				t.Fatal("fingerprint leaked")
			}
			if test.name == "local show" && !strings.Contains(w.Body.String(), "literal-secret") {
				t.Fatal("show omitted definition")
			}
		})
	}
	entries, err = c.List(context.Background())
	if err != nil || len(entries) != 1 {
		t.Fatalf("mutation changed config: %v %v", entries, err)
	}
}

func TestMCPServerSideDefinition(t *testing.T) {
	ctx := context.Background()
	c := mcp.Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	path := filepath.Join(c.Workspace, "definition.json")
	if err := os.WriteFile(
		path,
		[]byte(`{"transport":"stdio","command":"never-launch"}`),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	if err := applyMCP(
		ctx,
		c,
		MCPMutation{Action: "add", Name: "fixture", File: "definition.json"},
	); err != nil {
		t.Fatal(err)
	}
	entries, err := c.List(ctx)
	if err != nil || len(entries) != 1 || entries[0].Server.Command != "never-launch" {
		t.Fatalf("server definition: %+v %v", entries, err)
	}
	if err := applyMCP(ctx, c, MCPMutation{Action: "disable", Name: "fixture"}); err != nil {
		t.Fatal(err)
	}
	entries, err = c.List(ctx)
	if err != nil || !entries[0].Disabled {
		t.Fatalf("disable: %+v %v", entries, err)
	}
	if err := os.Symlink(path, filepath.Join(c.Workspace, "link.json")); err != nil {
		t.Fatal(err)
	}
	if _, err := readMCPFile(c.Workspace, "link.json"); err == nil {
		t.Fatal("symlink accepted")
	}
	if err := applyMCP(ctx, c, MCPMutation{Action: "remove", Name: "fixture"}); err != nil {
		t.Fatal(err)
	}
}
