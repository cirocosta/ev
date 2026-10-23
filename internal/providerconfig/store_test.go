package providerconfig

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
)

func seed() Config {
	return Config{
		Connections: []Connection{
			{ID: "codex", Name: "Codex", Adapter: "codex"},
			{ID: "ai-model-router", Name: "Router", Adapter: "router"},
			{ID: "custom", Name: "Custom", Adapter: "chat", BaseURL: "http://localhost:1234/v1"},
		},
		Defaults: Defaults{
			Work:       Assignment{Connection: "codex", Enabled: true},
			Background: Assignment{Connection: "ai-model-router", Enabled: true, Budget: 60},
		},
	}
}
func store(t *testing.T) *Store { t.Helper(); return New(t.TempDir(), "", nil, seed()) }
func TestSeedConflictAndDefaults(t *testing.T) {
	s := store(t)
	snap, err := s.Read()
	if err != nil {
		t.Fatal(err)
	}
	if _, err = os.Stat(filepath.Join(s.home, "providers.json")); !errors.Is(err, os.ErrNotExist) {
		t.Fatal("read wrote migration")
	}
	d := snap.Config.Defaults
	d.Work.Model = "custom-model"
	saved, err := s.SaveDefaults(snap.Revision, d)
	if err != nil {
		t.Fatal(err)
	}
	if len(saved.Config.Connections) != 3 || saved.Revision == snap.Revision {
		t.Fatal("lost connections or revision")
	}
	if _, err = s.Save(snap.Revision, seed()); !errors.Is(err, ErrConflict) {
		t.Fatal(err)
	}
	info, _ := os.Stat(filepath.Join(s.home, "providers.json"))
	if info.Mode().Perm() != 0o600 {
		t.Fatal(info.Mode())
	}
}

func TestConcurrentWriters(t *testing.T) {
	s := store(t)
	snap, _ := s.Read()
	var wg sync.WaitGroup
	results := make(chan error, 2)
	for range 2 {
		wg.Go(func() {
			other := New(s.home, "", nil, seed())
			c := seed()
			c.Defaults.Work.Model = "changed"
			_, err := other.Save(snap.Revision, c)
			results <- err
		})
	}
	wg.Wait()
	close(results)
	successes, conflicts := 0, 0
	for err := range results {
		if err == nil {
			successes++
		} else if errors.Is(err, ErrConflict) {
			conflicts++
		} else {
			t.Fatal(err)
		}
	}
	if successes != 1 || conflicts != 1 {
		t.Fatal(successes, conflicts)
	}
}

func TestAuthIsolationLogoutAndRedaction(t *testing.T) {
	s := store(t)
	s.getenv = func(name string) string {
		if name == "AI_MODEL_ROUTER_KEY" {
			return "secret-env"
		}
		return ""
	}
	before, _ := s.Read()
	if key, err := s.Key("ai-model-router"); err != nil || key != "secret-env" {
		t.Fatal(key, err)
	}
	if _, err := s.Key("custom"); err == nil {
		t.Fatal("custom used built-in auth")
	}
	for _, source := range []string{"key", "logged-out", "auto"} {
		if err := s.SetAuth(
			providerRevision(t, s),
			"ai-model-router",
			source,
			"secret-saved",
		); err != nil {
			t.Fatal(err)
		}
		key, err := s.Key("ai-model-router")
		switch source {
		case "key":
			if err != nil || key != "secret-saved" {
				t.Fatal(err)
			}
		case "logged-out":
			if err == nil {
				t.Fatal("logout fallback")
			}
		case "auto":
			if err != nil || key != "secret-env" {
				t.Fatal(err)
			}
		}
		snap, err := s.Read()
		if err != nil {
			t.Fatal(err)
		}
		data, _ := json.Marshal(snap)
		if strings.Contains(string(data), "secret-") {
			t.Fatal("secret leak")
		}
		if snap.Revision != before.Revision {
			t.Fatal("auth changed revision")
		}
	}
	if err := s.SetAuth(providerRevision(t, s), "codex", "key", "secret"); err == nil {
		t.Fatal("accepted subscription key")
	}
}

func TestValidationBoundaries(t *testing.T) {
	for _, raw := range []string{"http://example.com", "https://user:secret@example.com", "https://example.com?key=secret", "https://example.com/#secret", "file:///tmp/x"} {
		t.Run(raw, func(t *testing.T) {
			c := seed()
			c.Connections[2].BaseURL = raw
			if Validate(c) == nil {
				t.Fatal("accepted unsafe URL")
			}
		})
	}
	c := seed()
	c.Defaults.Background.Enabled = false
	c.Defaults.Background.Connection = "missing"
	if Validate(c) == nil {
		t.Fatal("ignored disabled reference")
	}
	c = seed()
	c.Connections[0].ID = "other"
	if Validate(c) == nil {
		t.Fatal("custom subscription")
	}
}

func TestOverridesAndResolve(t *testing.T) {
	env := map[string]string{
		"EV_PROVIDER": "ai-model-router",
		"EV_MODEL":    "new-model",
		"EV_ROUTINES": "off",
		"EV_VOICE":    "cove",
	}
	s := New(t.TempDir(), "", func(k string) string { return env[k] }, seed())
	snap, err := s.Read()
	if err != nil {
		t.Fatal(err)
	}
	if snap.Config.Defaults.Work.Connection != "codex" ||
		snap.Effective.Work.Connection != "ai-model-router" ||
		len(snap.Overrides) != 4 {
		t.Fatal(snap)
	}
	conn, a, err := s.Resolve("work")
	if err != nil || conn.ID != "ai-model-router" || a.Model != "new-model" {
		t.Fatal(conn, a, err)
	}
	if _, _, err = s.Resolve("background"); err == nil {
		t.Fatal("resolved disabled role")
	}
}

func TestPrivateReadBoundaries(t *testing.T) {
	for _, kind := range []string{"symlink", "public", "directory", "oversize"} {
		t.Run(kind, func(t *testing.T) {
			s := store(t)
			p := filepath.Join(s.home, "providers.json")
			switch kind {
			case "symlink":
				if err := os.Symlink("/etc/passwd", p); err != nil {
					t.Fatal(err)
				}
			case "public":
				_ = os.WriteFile(p, []byte(`{}`), 0o644)
			case "directory":
				_ = os.Mkdir(p, 0o700)
			case "oversize":
				_ = os.WriteFile(p, make([]byte, maxBytes+1), 0o600)
			}
			if _, err := s.Read(); err == nil || strings.Contains(err.Error(), s.home) {
				t.Fatal(err)
			}
		})
	}
}

func TestSubscriptionLocalReadAndTombstone(t *testing.T) {
	s := store(t)
	s.codexHome = t.TempDir()
	path := filepath.Join(s.codexHome, "auth.json")
	original := []byte(`{"tokens":{"access_token":"secret-subscription","account_id":"account"}}`)
	if err := os.WriteFile(path, original, 0o600); err != nil {
		t.Fatal(err)
	}
	snap, err := s.Read()
	if err != nil {
		t.Fatal(err)
	}
	if !snap.Providers[0].AuthConfigured {
		t.Fatal(snap.Providers[0])
	}
	data, _ := json.Marshal(snap.Providers)
	if strings.Contains(string(data), "secret-subscription") ||
		strings.Contains(string(data), "localhost") {
		t.Fatal("discovery leaked credential or URL")
	}
	if err = s.SetAuth(providerRevision(t, s), "codex", "logged-out", ""); err != nil {
		t.Fatal(err)
	}
	if _, err = s.Key("codex"); err == nil {
		t.Fatal("logout ignored")
	}
	if err = s.SetAuth(providerRevision(t, s), "codex", "auto", ""); err != nil {
		t.Fatal(err)
	}
	if _, err = s.Key("codex"); err != nil {
		t.Fatal(err)
	}
	after, err := os.ReadFile(path)
	if err != nil || string(after) != string(original) {
		t.Fatal("external login changed", err)
	}
}

func TestCredentialSymlinkAndPermissions(t *testing.T) {
	for _, kind := range []string{"symlink", "public"} {
		t.Run(kind, func(t *testing.T) {
			s := store(t)
			path := s.authPath("ai-model-router")
			if kind == "symlink" {
				if err := os.Symlink("/etc/passwd", path); err != nil {
					t.Fatal(err)
				}
			} else {
				if err := os.WriteFile(
					path,
					[]byte(`{"source":"key","key":"secret"}`),
					0o644,
				); err != nil {
					t.Fatal(err)
				}
			}
			if _, err := s.Key(
				"ai-model-router",
			); err == nil ||
				strings.Contains(err.Error(), s.home) {
				t.Fatal(err)
			}
			snap, err := s.Read()
			if err != nil {
				t.Fatal(err)
			}
			if snap.Providers[1].AuthConfigured {
				t.Fatal("unsafe credential accepted")
			}
		})
	}
}
