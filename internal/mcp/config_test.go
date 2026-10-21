package mcp

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"testing"
)

func testConfig(t *testing.T) Config {
	t.Helper()
	return Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
}

func project(t *testing.T, c Config, servers map[string]Server) {
	t.Helper()
	b, e := json.Marshal(configFile{servers})
	if e != nil {
		t.Fatal(e)
	}
	if e = os.WriteFile(filepath.Join(c.Workspace, ".mcp.json"), b, 0o644); e != nil {
		t.Fatal(e)
	}
}

func TestDecodeStrict(t *testing.T) {
	for _, s := range []string{`null`, `[]`, `{"servers":{},"servers":{}}`, `{"servers":{"x":{"transport":"stdio","command":"x","command":"y"}}}`, `{"unknown":1}`, `{"servers":{}} {}`, strings.Repeat(" ", configLimit+1), `{"servers":`} {
		t.Run(s[:min(len(s), 40)], func(t *testing.T) {
			var f configFile
			if Decode([]byte(s), &f) == nil {
				t.Fatal("accepted invalid JSON")
			}
		})
	}
}

func TestConfigTrustBindsDefinitionAndCanonicalWorkspace(t *testing.T) {
	ctx := context.Background()
	c := testConfig(t)
	s := Server{Transport: "stdio", Command: "never-execute", Args: []string{"one"}}
	project(t, c, map[string]Server{"test": s})
	list, e := c.List(ctx)
	if e != nil || len(list) != 1 || list[0].Trust != "unapproved" {
		t.Fatalf("list=%v err=%v", list, e)
	}
	fp := list[0].Fingerprint
	link := filepath.Join(t.TempDir(), "workspace")
	if e = os.Symlink(c.Workspace, link); e != nil {
		t.Fatal(e)
	}
	alias := c
	alias.Workspace = link
	if e = alias.Trust(ctx, "test", fp, "approve"); e != nil {
		t.Fatal(e)
	}
	list, e = c.List(ctx)
	if e != nil || list[0].Trust != "approved" {
		t.Fatalf("approval missing: %v %v", list, e)
	}
	s.Args = []string{"two"}
	project(t, c, map[string]Server{"test": s})
	if e = c.Trust(ctx, "test", fp, "approve"); e == nil {
		t.Fatal("stale fingerprint approved")
	}
	list, e = c.List(ctx)
	if e != nil || list[0].Trust != "unapproved" {
		t.Fatalf("changed definition authorized: %v %v", list, e)
	}
	if e = c.Trust(ctx, "test", list[0].Fingerprint, "reject"); e != nil {
		t.Fatal(e)
	}
	list, _ = c.List(ctx)
	if list[0].Trust != "rejected" {
		t.Fatal("revocation missing")
	}
	b, _ := json.Marshal(list)
	if strings.Contains(string(b), "never-execute") {
		t.Fatal("listing leaked definition")
	}
}

func TestConfigProfileOverrideAndConcurrentWrites(t *testing.T) {
	ctx := context.Background()
	c := testConfig(t)
	project(t, c, map[string]Server{"a": {Transport: "stdio", Command: "project"}})
	var wg sync.WaitGroup
	errs := make(chan error, 2)
	for _, name := range []string{"a", "b"} {
		wg.Add(1)
		go func() {
			defer wg.Done()
			errs <- c.Save(ctx, name, Server{Transport: "stdio", Command: "profile", Disabled: true})
		}()
	}
	wg.Wait()
	close(errs)
	for e := range errs {
		if e != nil {
			t.Fatal(e)
		}
	}
	list, e := c.List(ctx)
	if e != nil || len(list) != 2 {
		t.Fatalf("list %v: %v", list, e)
	}
	for _, entry := range list {
		if entry.Source != "profile" || !entry.Disabled || entry.Trust != "approved" {
			t.Fatalf("bad override %+v", entry)
		}
	}
	st, e := os.Stat(filepath.Join(c.ProfileDir, "mcp.json"))
	if e != nil || st.Mode().Perm() != 0o600 {
		t.Fatalf("private mode: %v %v", st, e)
	}
	if e = c.Enable(ctx, "a", true); e != nil {
		t.Fatal(e)
	}
	if e = c.Remove(ctx, "b"); e != nil {
		t.Fatal(e)
	}
}

func TestConfigRejectUnsafeFiles(t *testing.T) {
	for _, private := range []bool{false, true} {
		t.Run(map[bool]string{false: "project", true: "profile"}[private], func(t *testing.T) {
			c := testConfig(t)
			path := filepath.Join(c.Workspace, ".mcp.json")
			if private {
				path = filepath.Join(c.ProfileDir, "mcp.json")
			}
			target := filepath.Join(t.TempDir(), "target")
			if e := os.WriteFile(target, []byte(`{"servers":{}}`), 0o600); e != nil {
				t.Fatal(e)
			}
			if e := os.Symlink(target, path); e != nil {
				t.Fatal(e)
			}
			if _, e := c.List(context.Background()); e == nil {
				t.Fatal("symlink accepted")
			}
			_ = os.Remove(path)
			if e := syscall.Mkfifo(path, 0o600); e != nil {
				t.Fatal(e)
			}
			if _, e := c.List(context.Background()); e == nil {
				t.Fatal("FIFO accepted")
			}
			_ = os.Remove(path)
			if private {
				if e := os.WriteFile(path, []byte(`{"servers":{}}`), 0o644); e != nil {
					t.Fatal(e)
				}
				if _, e := c.List(context.Background()); e == nil {
					t.Fatal("public private config accepted")
				}
			}
		})
	}
}

func TestValidateBoundaries(t *testing.T) {
	for _, s := range []Server{
		{Transport: "sse", URL: "https://example.com"}, {Transport: "http", URL: "http://example.com"}, {Transport: "http", URL: "https://user:pass@example.com"}, {Transport: "http", URL: "https://example.com/#secret"}, {Transport: "http", URL: "https://example.com", Headers: map[string]string{"Authorization": "secret"}}, {Transport: "http", URL: "https://example.com", Headers: map[string]string{"MCP-Session-ID": "x"}}, {Transport: "http", URL: "https://example.com", HeaderEnv: map[string]string{"x-token": "TOKEN"}, Headers: map[string]string{"X-Token": "x"}}, {Transport: "stdio", Command: "x", OAuth: &OAuthConfig{}},
	} {
		if ValidateServer("test", s) == nil {
			t.Fatalf("accepted %+v", s)
		}
	}
	for _, address := range []string{"http://127.0.0.1:123/mcp", "http://[::1]/mcp", "https://example.com/mcp"} {
		if e := ValidateServer("good", Server{Transport: "http", URL: address}); e != nil {
			t.Fatal(e)
		}
	}
}

func TestConfigStandaloneSSE(t *testing.T) {
	for _, tt := range []struct {
		name, data string
		valid      bool
		disabled   bool
	}{
		{"default", `{"transport":"http","url":"https://example.com"}`, true, false},
		{"enabled", `{"transport":"http","url":"https://example.com","disable_standalone_sse":false}`, true, false},
		{"disabled", `{"transport":"http","url":"https://example.com","disable_standalone_sse":true}`, true, true},
		{"stdio", `{"transport":"stdio","command":"x","disable_standalone_sse":true}`, false, true},
		{"wrong_type", `{"transport":"http","url":"https://example.com","disable_standalone_sse":"true"}`, false, false},
	} {
		t.Run(tt.name, func(t *testing.T) {
			var s Server
			err := Decode([]byte(tt.data), &s)
			if err == nil {
				err = ValidateServer("test", s)
			}
			if (err == nil) != tt.valid {
				t.Fatalf("validation = %v, want valid=%v", err, tt.valid)
			}
			if !tt.valid {
				return
			}
			c := testConfig(t)
			if err = c.Save(context.Background(), "test", s); err != nil {
				t.Fatal(err)
			}
			entries, err := c.List(context.Background())
			if err != nil || len(entries) != 1 ||
				entries[0].Server.DisableStandaloneSSE != tt.disabled {
				t.Fatalf("round trip = %+v, %v", entries, err)
			}
		})
	}
}

func TestConfigStandaloneSSEBindsTrust(t *testing.T) {
	ctx := context.Background()
	c := testConfig(t)
	s := Server{Transport: "http", URL: "https://example.com"}
	project(t, c, map[string]Server{"test": s})
	fp := fingerprint(s)
	if err := c.Trust(ctx, "test", fp, "approve"); err != nil {
		t.Fatal(err)
	}
	s.DisableStandaloneSSE = true
	project(t, c, map[string]Server{"test": s})
	entries, err := c.List(ctx)
	if err != nil || len(entries) != 1 || entries[0].Trust != "unapproved" ||
		entries[0].Fingerprint == fp {
		t.Fatalf("changed transport option retained trust: %+v, %v", entries, err)
	}
}

func TestConfigRejectCaseAliasedFields(t *testing.T) {
	for _, data := range []string{`{"servers":{"test":{"transport":"stdio","Transport":"http","command":"x"}}}`, `{"Servers":{}}`} {
		var f configFile
		if Decode([]byte(data), &f) == nil {
			t.Fatal("accepted case alias for configuration field")
		}
	}
}

// Claude Code and other tools keep their own .mcp.json; ev turns ignore a
// project file they cannot use, while management still reports it.
func TestUsableIgnoresForeignProjectFile(t *testing.T) {
	ctx := context.Background()
	c := testConfig(t)
	if e := c.Save(ctx, "mine", Server{Transport: "stdio", Command: "/bin/true"}); e != nil {
		t.Fatal(e)
	}
	foreign := `{"mcpServers":{"x":{"type":"stdio","command":"x"}}}`
	if e := os.WriteFile(
		filepath.Join(c.Workspace, ".mcp.json"),
		[]byte(foreign),
		0o644,
	); e != nil {
		t.Fatal(e)
	}
	if _, e := c.List(ctx); e == nil || !strings.Contains(e.Error(), ".mcp.json") {
		t.Fatalf("strict list error = %v", e)
	}
	list, e := c.Usable(ctx)
	if e != nil || len(list) != 1 || list[0].Name != "mine" {
		t.Fatalf("usable = %v, %v", list, e)
	}
}
