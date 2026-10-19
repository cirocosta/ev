package project

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestLoadContract(t *testing.T) {
	for _, tc := range []struct {
		name, data string
		valid      bool
	}{
		{"absent section", `{"model":"other"}`, true},
		{"catalog", `{"projects":{"ev":{"repository":"https://github.com/cirocosta/ev","base_branch":"main"}}}`, true},
		{"malformed", `{`, false},
		{"null settings", `null`, false},
		{"null projects", `{"projects":null}`, false},
		{"missing base", `{"projects":{"ev":{"repository":"/tmp/repo"}}}`, false},
		{"unknown field", `{"projects":{"ev":{"repository":"/tmp/repo","base_branch":"main","extra":true}}}`, false},
		{"duplicate", `{"projects":{},"projects":{}}`, false},
		{"nested duplicate", `{"projects":{"ev":{"repository":"/tmp/a","repository":"/tmp/b","base_branch":"main"}}}`, false},
		{"trailing", `{} {}`, false},
		{"secret", `{"projects":{"ev":{"repository":"https://user:SECRET@example.com/a","base_branch":"main"}}}`, false},
	} {
		t.Run(tc.name, func(t *testing.T) {
			path := filepath.Join(t.TempDir(), "settings.json")
			if err := os.WriteFile(path, []byte(tc.data), 0o600); err != nil {
				t.Fatal(err)
			}
			catalog, err := Load(path)
			if tc.valid {
				if err != nil {
					t.Fatal(err)
				}
				if catalog == nil {
					t.Fatal("nil catalog")
				}
				return
			}
			if err == nil {
				t.Fatal("expected error")
			}
			if !strings.Contains(err.Error(), path) || strings.Contains(err.Error(), "SECRET") {
				t.Fatalf("unsafe or unactionable error: %v", err)
			}
		})
	}
	t.Run("missing file", func(t *testing.T) {
		c, e := Load(filepath.Join(t.TempDir(), "missing"))
		if e != nil || len(c) != 0 {
			t.Fatalf("%v %v", c, e)
		}
	})
	t.Run("unreadable", func(t *testing.T) {
		if _, err := Load(t.TempDir()); err == nil {
			t.Fatal("expected read error")
		}
	})
}

func TestDefinitionContract(t *testing.T) {
	for _, endpoint := range []string{"https://example.com/a.git", "ssh://git@example.com:2222/a.git", "git@example.com:a.git", "/tmp/a.git", "file:///tmp/a.git"} {
		t.Run(endpoint, func(t *testing.T) {
			if err := (Definition{Repository: endpoint, BaseBranch: "release/v2"}).Validate(
				"ev",
			); err != nil {
				t.Fatal(err)
			}
		})
	}
	for _, endpoint := range []string{"", "-repo", "relative/path", "ext::cmd", "http://example.com/a", "https://user@example.com/a", "ssh://user:SECRET@example.com/a", "https://example.com/a?token=SECRET", "https://example.com/a#SECRET", "file://remote/tmp/a", "https:///a", "git@host:", "https://example.com/a\n"} {
		t.Run("reject "+endpoint, func(t *testing.T) {
			err := (Definition{Repository: endpoint, BaseBranch: "main"}).Validate("ev")
			if err == nil {
				t.Fatal("accepted endpoint")
			}
			if strings.Contains(err.Error(), "SECRET") {
				t.Fatal(err)
			}
		})
	}
	for _, base := range []string{"", "-main", "refs/heads/main", "a..b", "a@{b", "a.lock", "a/.b", "a//b", "a b", "a~1", "a^", "a:", "a?", "a[", "a\\b", "a/", "a.", "@"} {
		if err := (Definition{Repository: "/tmp/repo", BaseBranch: base}).Validate(
			"ev",
		); err == nil {
			t.Errorf("accepted base %q", base)
		}
	}
	for _, alias := range []string{"", "-ev", "../ev", "a/b", "a b", strings.Repeat("a", 65), "é"} {
		if err := (Definition{Repository: "/tmp/repo", BaseBranch: "main"}).Validate(
			alias,
		); err == nil {
			t.Errorf("accepted alias %q", alias)
		}
	}
}

func TestEndpointIdentity(t *testing.T) {
	a := Definition{Repository: "ssh://git@example.com:22/a.git", BaseBranch: "main"}
	b := Definition{Repository: "https://example.com/a.git", BaseBranch: "main"}
	if a.Identity() != b.Identity() {
		t.Fatal("grouping differs")
	}
	if a.EndpointHash() == b.EndpointHash() || len(a.EndpointHash()) != 64 {
		t.Fatal("cache identity lost endpoint")
	}
	c := a
	c.Repository = "ssh://other@example.com:2222/a.git"
	if a.EndpointHash() == c.EndpointHash() {
		t.Fatal("cache identity lost routing")
	}
}

func TestSnapshot(t *testing.T) {
	path := filepath.Join(t.TempDir(), "settings.json")
	write := func(base string) {
		t.Helper()
		if err := os.WriteFile(
			path,
			[]byte(`{"projects":{"ev":{"repository":"/tmp/repo","base_branch":"`+base+`"}}}`),
			0o600,
		); err != nil {
			t.Fatal(err)
		}
	}
	write("main")
	first, err := Load(path)
	if err != nil {
		t.Fatal(err)
	}
	write("next")
	second, err := Load(path)
	if err != nil {
		t.Fatal(err)
	}
	if first["ev"].BaseBranch != "main" || second["ev"].BaseBranch != "next" {
		t.Fatal("snapshot changed")
	}
}
