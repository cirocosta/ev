package llm

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestRouterEndpoint(t *testing.T) {
	for _, c := range []struct{ in, want string }{
		{"", RouterURL + "/chat/completions"},
		{"http://127.0.0.1:123/v1/", "http://127.0.0.1:123/v1/chat/completions"},
		{"http://[::1]:123", "http://[::1]:123/chat/completions"},
		{"https://localhost/v1", "https://localhost/v1/chat/completions"},
	} {
		got, err := RouterEndpoint(c.in)
		if err != nil || got != c.want {
			t.Errorf("%q: %q, %v", c.in, got, err)
		}
	}
	for _, in := range []string{"https://example.com/v1", "http://localhost.evil/v1", "http://user@localhost", "http://localhost/?key=x", "http://localhost/#x", "file://localhost/v1", "http://0.0.0.0"} {
		if _, err := RouterEndpoint(in); err == nil {
			t.Errorf("accepted %q", in)
		}
	}
}

func TestRouterKey(t *testing.T) {
	for _, c := range []struct {
		name, body, env, want string
		bad                   bool
	}{
		{"missing", "", "env", "env", false},
		{"auto", `{"source":"auto","key":"saved"}`, "env", "env", false},
		{"auto saved", `{"source":"auto","key":"saved"}`, "", "saved", false},
		{"legacy", `{"key":"saved"}`, "", "saved", false},
		{"explicit", `{"source":"key","key":"saved"}`, "env", "saved", false},
		{"logout", `{"source":"logged-out","key":"saved"}`, "env", "", true},
		{"empty key", `{"source":"key"}`, "env", "", true},
		{"unknown", `{"source":"other","key":"secret"}`, "env", "", true},
		{"invalid", `{"key":`, "env", "", true},
	} {
		t.Run(c.name, func(t *testing.T) {
			dir := t.TempDir()
			if c.body != "" {
				if err := os.WriteFile(
					filepath.Join(dir, "router-auth.json"),
					[]byte(c.body),
					0o600,
				); err != nil {
					t.Fatal(err)
				}
			}
			got, err := RouterKey(dir, func(string) string { return c.env })
			if (err != nil) != c.bad || got != c.want {
				t.Fatalf("%q, %v", got, err)
			}
			if err != nil && strings.Contains(err.Error(), "secret") {
				t.Fatal("leaked key")
			}
		})
	}
}

func TestRouterKeyRejectsUnsafeFiles(t *testing.T) {
	for _, kind := range []string{"public", "directory", "symlink", "oversized"} {
		t.Run(kind, func(t *testing.T) {
			dir := t.TempDir()
			p := filepath.Join(dir, "router-auth.json")
			var err error
			switch kind {
			case "public":
				err = os.WriteFile(p, []byte(`{"key":"key"}`), 0o644)
			case "directory":
				err = os.Mkdir(p, 0o700)
			case "symlink":
				err = os.Symlink(filepath.Join(dir, "missing"), p)
			case "oversized":
				err = os.WriteFile(p, []byte(strings.Repeat(" ", 65537)), 0o600)
			}
			if err != nil {
				t.Fatal(err)
			}
			if _, err := RouterKey(dir, func(string) string { return "env" }); err == nil {
				t.Fatal("accepted unsafe file")
			}
		})
	}
}
