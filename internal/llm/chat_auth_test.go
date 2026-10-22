package llm

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestChatBase(t *testing.T) {
	for _, c := range []struct{ in, want string }{
		{"", OpenRouterURL},
		{"http://127.0.0.1:123/v1/", "http://127.0.0.1:123/v1"},
		{"http://[::1]:123", "http://[::1]:123"},
		{"https://localhost/v1", "https://localhost/v1"},
	} {
		got, err := ChatBase(OpenRouterURL, "EV_OPENROUTER_URL", c.in)
		if err != nil || got != c.want {
			t.Errorf("%q: %q, %v", c.in, got, err)
		}
	}
	for _, in := range []string{"https://example.com/v1", "http://localhost.evil/v1", "http://user@localhost", "http://localhost/?key=x", "http://localhost/#x", "file://localhost/v1", "http://0.0.0.0"} {
		_, err := ChatBase(OpenRouterURL, "EV_OPENROUTER_URL", in)
		if err == nil || !strings.Contains(err.Error(), "EV_OPENROUTER_URL") {
			t.Errorf("%q: %v", in, err)
		}
	}
}

func TestChatAuthKey(t *testing.T) {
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
		for _, auth := range []ChatAuth{RouterAuth, OpenRouterAuth} {
			t.Run(auth.File+"/"+c.name, func(t *testing.T) {
				dir := t.TempDir()
				if c.body != "" {
					if err := os.WriteFile(
						filepath.Join(dir, auth.File),
						[]byte(c.body),
						0o600,
					); err != nil {
						t.Fatal(err)
					}
				}
				getenv := func(name string) string {
					if name != auth.Env {
						return "other provider's key"
					}
					return c.env
				}
				got, err := auth.Key(dir, getenv)
				if (err != nil) != c.bad || got != c.want {
					t.Fatalf("%q, %v", got, err)
				}
				if err != nil && strings.Contains(err.Error(), "secret") {
					t.Fatal("leaked key")
				}
			})
		}
	}
}

func TestChatAuthRejectsUnsafeFiles(t *testing.T) {
	for _, kind := range []string{"public", "directory", "symlink", "oversized"} {
		t.Run(kind, func(t *testing.T) {
			dir := t.TempDir()
			p := filepath.Join(dir, OpenRouterAuth.File)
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
			if _, err := OpenRouterAuth.Key(dir, func(string) string { return "env" }); err == nil {
				t.Fatal("accepted unsafe file")
			}
		})
	}
}

func TestChatAuthHintModerationVsKey(t *testing.T) {
	if h := OpenRouterAuth.hint(
		403,
		"Your request was rejected by our moderation system.",
	); h == "" ||
		!strings.Contains(h, "flagged by moderation") {
		t.Fatalf("moderation 403 hint = %q", h)
	}
	if h := OpenRouterAuth.hint(
		403,
		"Invalid API key provided.",
	); !strings.Contains(h, "openrouter-auth.json") ||
		strings.Contains(h, "flagged") {
		t.Fatalf("key 403 hint = %q", h)
	}
	if h := OpenRouterAuth.hint(
		403,
		"Moderation flagged this request.",
	); !strings.Contains(
		h,
		"rephrase",
	) {
		t.Fatalf("moderation 403 hint = %q", h)
	}
}
