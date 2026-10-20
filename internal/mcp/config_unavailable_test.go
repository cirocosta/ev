package mcp

import (
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"testing"
)

func TestConfigUnavailableProfile(t *testing.T) {
	if os.Getenv("EV_MCP_EMPTY_PROFILE_TEST") == "1" {
		checkUnavailableProfile(t)
		return
	}
	cwd := t.TempDir()
	cmd := exec.Command(os.Args[0], "-test.run=^TestConfigUnavailableProfile$", "-test.v")
	cmd.Dir = cwd
	cmd.Env = append(os.Environ(), "EV_MCP_EMPTY_PROFILE_TEST=1")
	if out, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("empty-profile subprocess: %v\n%s", err, out)
	}
}

func checkUnavailableProfile(t *testing.T) {
	t.Helper()
	cwd, err := os.Getwd()
	if err != nil {
		t.Fatal(err)
	}
	c := Config{Workspace: cwd}
	s := Server{Transport: "http", URL: "http://127.0.0.1:1/mcp", OAuth: &OAuthConfig{}}
	project(t, c, map[string]Server{"test": s})
	canonical, err := c.canonical()
	if err != nil {
		t.Fatal(err)
	}
	fixtures := map[string]any{
		"mcp.json": configFile{Servers: map[string]Server{"injected": s}},
		"mcp-trust.json": map[string]string{
			trustKey(canonical, "test", fingerprint(s)): "approved",
		},
	}
	for name, value := range fixtures {
		b, err := json.Marshal(value)
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(name, b, 0o600); err != nil {
			t.Fatal(err)
		}
	}
	t.Run("list", func(t *testing.T) {
		entries, err := c.List(context.Background())
		if err != nil || len(entries) != 1 || entries[0].Name != "test" ||
			entries[0].Trust != "unapproved" ||
			entries[0].Source != "project" {
			t.Fatalf("project-only unapproved list: entries=%v err=%v", entries, err)
		}
	})
	t.Run("trust-read", func(t *testing.T) {
		trust, err := c.loadTrust()
		if err != nil || len(trust) != 0 {
			t.Fatalf("unavailable profile read cwd trust: %v %v", trust, err)
		}
	})
	checkUnavailableMutations(t, c, s)
	if _, err := os.Stat(filepath.Join(cwd, "mcp-auth")); !os.IsNotExist(err) {
		t.Fatalf("auth storage created: %v", err)
	}
	if _, err := os.Stat(filepath.Join(cwd, "mcp.lock")); !os.IsNotExist(err) {
		t.Fatalf("profile lock created: %v", err)
	}
	for name, value := range fixtures {
		want, _ := json.Marshal(value)
		got, err := os.ReadFile(name)
		if err != nil || string(got) != string(want) {
			t.Fatalf("cwd fixture %s changed: %q %v", name, got, err)
		}
	}
}

func checkUnavailableMutations(t *testing.T, c Config, s Server) {
	t.Helper()
	ctx := context.Background()
	a := Auth{Config: c}
	entry := Entry{Name: "test", Source: "project", Server: s, Fingerprint: fingerprint(s)}
	operations := map[string]func() error{
		"save":   func() error { return c.Save(ctx, "test", s) },
		"remove": func() error { return c.Remove(ctx, "test") },
		"enable": func() error { return c.Enable(ctx, "test", true) },
		"trust":  func() error { return c.Trust(ctx, "test", entry.Fingerprint, "approve") },
		"login": func() error {
			return a.Login(
				ctx,
				"test",
				func(string) error { t.Error("presented login URL"); return nil },
			)
		},
		"logout":      func() error { return a.Logout(ctx, "test") },
		"credentials": func() error { _, err := a.Credentials(ctx, entry, ""); return err },
		"headers":     func() error { _, err := a.Headers(ctx, entry); return err },
	}
	for name, operation := range operations {
		t.Run(name, func(t *testing.T) {
			err := operation()
			if err == nil || !strings.Contains(err.Error(), "profile storage unavailable") ||
				!strings.Contains(err.Error(), "configure") {
				t.Fatalf("expected actionable unavailable error, got %v", err)
			}
		})
	}
}
