package providerconfig

import (
	"encoding/json"
	"os"
	"path/filepath"
	"testing"
)

func TestIntegrationOverrides(t *testing.T) {
	c := seed()
	c.Defaults.Work.Model = "old"
	c.Connections[1].Models = []string{"first"}
	env := map[string]string{"EV_PROVIDER": "ai-model-router", "EV_ROUTINES": "off", "EV_JEV": "on"}
	s := New(t.TempDir(), "", func(k string) string { return env[k] }, c)
	effective, _ := s.overrides(c)
	if effective.Defaults.Work.Model != "first" {
		t.Error("retained previous model")
	}
	if effective.Defaults.Background.Enabled || effective.Defaults.Decisions.Enabled {
		t.Error("routines off did not disable all audits")
	}
}

func TestStableRouterCredentials(t *testing.T) {
	s := store(t)
	s.getenv = func(k string) string {
		if k == "AI_MODEL_ROUTER_KEY" {
			return "env-key"
		}
		return ""
	}
	for _, id := range []string{"ai-model-router", "router", "custom"} {
		_, key, err := s.credentials(Connection{ID: id, Adapter: "router"})
		if id == "ai-model-router" {
			if err != nil || key != "env-key" {
				t.Error(key, err)
			}
		} else if err == nil {
			t.Error("custom inherited builtin", id)
		}
	}
}

func TestAssignmentValidation(t *testing.T) {
	for _, field := range []string{"effort", "model", "name", "voice", "chat"} {
		t.Run(field, func(t *testing.T) {
			c := seed()
			switch field {
			case "effort":
				c.Defaults.Work.Effort = "unknown"
			case "model":
				c.Defaults.Work.Model = "bad\nmodel"
			case "name":
				c.Connections[0].Name = "bad\nname"
			case "voice":
				c.Defaults.Realtime = Assignment{
					Enabled:    true,
					Connection: "codex",
					Model:      "gpt-live-1-codex",
					Voice:      "unknown",
				}
			case "chat":
				c.Defaults.Work.Connection = "custom"
			}
			if Validate(c) == nil {
				t.Error("accepted invalid", field)
			}
		})
	}
}

func TestCredentialDestinationBinding(t *testing.T) {
	s := store(t)
	if err := s.SetAuth(providerRevision(t, s), "custom", "key", "private"); err != nil {
		t.Fatal(err)
	}
	c, _ := s.Config()
	conn := c.Connections[2]
	conn.BaseURL = "https://another.example/v1"
	if _, _, err := s.credentials(conn); err == nil {
		t.Error("credential followed destination change")
	}
	conn.Adapter = "router"
	conn.BaseURL = ""
	if _, _, err := s.credentials(conn); err == nil {
		t.Error("credential followed adapter change")
	}
}

func TestInvalidEffectiveSaveDoesNotWrite(t *testing.T) {
	s := store(t)
	snap, err := s.Read()
	if err != nil {
		t.Fatal(err)
	}
	s.getenv = func(k string) string {
		if k == "EV_PROVIDER" {
			return "missing"
		}
		return ""
	}
	if _, err := s.Save(snap.Revision, snap.Config); err == nil {
		t.Fatal("accepted invalid override")
	}
	if _, err := os.Stat(filepath.Join(s.home, "providers.json")); !os.IsNotExist(err) {
		t.Fatal("wrote despite failure", err)
	}
}

func TestLegacyJevKeyOnlyBeforeSave(t *testing.T) {
	s := store(t)
	path := filepath.Join(t.TempDir(), "legacy-auth.json")
	if err := os.WriteFile(path, []byte(`{"key":"legacy"}`), 0o600); err != nil {
		t.Fatal(err)
	}
	settings, _ := json.Marshal(
		map[string]any{"routines": map[string]any{"jev": map[string]string{"key_file": path}}},
	)
	if err := os.WriteFile(filepath.Join(s.home, "settings.json"), settings, 0o600); err != nil {
		t.Fatal(err)
	}
	_, key, err := s.credentials(Connection{ID: "typesafe", Adapter: "typesafe"})
	if err != nil || key != "legacy" {
		t.Fatal(key, err)
	}
	snap, _ := s.Read()
	if _, err := s.Save(snap.Revision, snap.Config); err != nil {
		t.Fatal(err)
	}
	if _, _, err := s.credentials(Connection{ID: "typesafe", Adapter: "typesafe"}); err == nil {
		t.Fatal("legacy path used after save")
	}
}

func TestRemovedIDReusedWithDifferentAdapter(t *testing.T) {
	s := store(t)
	if err := s.SetAuth(providerRevision(t, s), "custom", "key", "private"); err != nil {
		t.Fatal(err)
	}
	snap, _ := s.Read()
	c := snap.Config
	c.Connections = c.Connections[:2]
	removed, err := s.Save(snap.Revision, c)
	if err != nil {
		t.Fatal(err)
	}
	c.Connections = append(c.Connections, Connection{ID: "custom", Name: "New", Adapter: "router"})
	if _, err := s.Save(removed.Revision, c); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Key("custom"); err == nil {
		t.Fatal("inherited key from removed connection")
	}
}

func TestValidEffortsAndFixedJevModel(t *testing.T) {
	for _, effort := range []string{"", "minimal", "low", "medium", "high"} {
		c := seed()
		c.Defaults.Work.Effort = effort
		if err := Validate(c); err != nil {
			t.Fatal(effort, err)
		}
	}
	c := seed()
	c.Connections = append(
		c.Connections,
		Connection{ID: "typesafe", Name: "Typesafe", Adapter: "typesafe"},
	)
	c.Defaults.Decisions = Assignment{
		Connection: "typesafe",
		Model:      "ignored-model",
		Enabled:    true,
		Budget:     20,
	}
	if Validate(c) == nil {
		t.Fatal("accepted ignored decision model")
	}
}

func TestRouterLegacyFile(t *testing.T) {
	s := store(t)
	if err := os.WriteFile(
		filepath.Join(s.home, "router-auth.json"),
		[]byte(`{"key":"legacy"}`),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	if key, err := s.Key("ai-model-router"); err != nil || key != "legacy" {
		t.Fatal(key, err)
	}
}

func TestProviderOverrideModelSelection(t *testing.T) {
	c := seed()
	c.Defaults.Work.Model = "previous"
	s := store(t)
	env := map[string]string{"EV_PROVIDER": "ai-model-router"}
	s.getenv = func(k string) string { return env[k] }
	effective, _ := s.overrides(c)
	if effective.Defaults.Work.Model != "" {
		t.Fatal("did not delegate to adapter default")
	}
	env["EV_MODEL"] = "explicit"
	effective, _ = s.overrides(c)
	if effective.Defaults.Work.Model != "explicit" {
		t.Fatal("lost explicit model")
	}
}
