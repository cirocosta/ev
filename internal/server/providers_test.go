package server

import (
	"net/http"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func providersConfig(manager *session.Manager, dir string) Config {
	return Config{
		Sessions: manager,
		Dir:      dir,
		Defaults: event.Settings{Model: "a", Effort: "low", Permissions: event.FullAccess},
		Providers: []Provider{
			{Name: "codex", Models: []string{"a", "b"}},
			{Name: "claude", Models: []string{"default", "opus"}},
		},
	}
}

// settingsOf folds the log of session id into its settings.
func settingsOf(t *testing.T, manager *session.Manager, id string) event.Settings {
	t.Helper()
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	var state event.State
	for _, e := range sub.Replay {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	return state.Session.Settings
}

func TestCreateSelectsProvider(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(providersConfig(manager, t.TempDir()), true, "")
	for _, c := range []struct {
		request CreateRequest
		want    event.Settings
	}{
		{CreateRequest{}, event.Settings{Model: "a"}},
		{CreateRequest{Model: "b"}, event.Settings{Model: "b"}},
		{CreateRequest{Provider: "codex"}, event.Settings{Model: "a"}},
		{CreateRequest{Provider: "claude"}, event.Settings{Provider: "claude", Model: "default"}},
		{
			CreateRequest{Provider: "claude", Model: "opus"},
			event.Settings{Provider: "claude", Model: "opus"},
		},
	} {
		c.request.ID = event.NewID()
		if w := post(t, h, "/v1/sessions", c.request); w.Code != http.StatusOK {
			t.Fatalf("%+v: %d %s", c.request, w.Code, w.Body)
		}
		got := settingsOf(t, manager, c.request.ID)
		if got.Provider != c.want.Provider || got.Model != c.want.Model || got.Effort != "low" {
			t.Errorf("%+v = %+v", c.request, got)
		}
	}
	w := post(t, h, "/v1/sessions", CreateRequest{ID: event.NewID(), Provider: "nope"})
	if w.Code != http.StatusBadRequest {
		t.Errorf("unknown provider: %d %s", w.Code, w.Body)
	}
}

func TestConfigureBringsTheProvidersModel(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(providersConfig(manager, t.TempDir()), true, "")
	id := event.NewID()
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create: %d %s", w.Code, w.Body)
	}
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("test")
	path := "/v1/sessions/" + id + "/settings"
	if w := post(t, h, path, event.Change{Provider: "claude"}); w.Code != http.StatusOK {
		t.Fatalf("configure: %d %s", w.Code, w.Body)
	}
	if got := settingsOf(t, manager, id); got.Provider != "claude" || got.Model != "default" {
		t.Errorf("settings = %+v", got)
	}
	// back to the provider of sessions that name none, with its default.
	if w := post(t, h, path, event.Change{Provider: "codex"}); w.Code != http.StatusOK {
		t.Fatalf("configure: %d %s", w.Code, w.Body)
	}
	if got := settingsOf(t, manager, id); got.Provider != "codex" || got.Model != "a" {
		t.Errorf("settings = %+v", got)
	}
	if w := post(t, h, path, event.Change{Provider: "nope"}); w.Code != http.StatusBadRequest {
		t.Errorf("unknown provider: %d %s", w.Code, w.Body)
	}
}

func TestModelsListsProviders(t *testing.T) {
	manager, _ := newManager(t)
	h := handler{config: providersConfig(manager, t.TempDir())}
	got := h.catalog()
	if len(got.Models) != 2 || got.Models[0] != "a" || len(got.Providers) != 2 {
		t.Fatalf("models = %+v", got)
	}
	if of := got.Of(""); of[0] != "a" {
		t.Errorf("default provider models = %v", of)
	}
	if of := got.Of("claude"); of[0] != "default" {
		t.Errorf("claude models = %v", of)
	}
	if of := (Models{Models: []string{"x"}}).Of("claude"); of[0] != "x" {
		t.Errorf("a server without providers lists %v", of)
	}
}

func TestEmptyProviderRequiresModel(t *testing.T) {
	manager, _ := newManager(t)
	config := providersConfig(manager, t.TempDir())
	config.Providers = append(config.Providers, Provider{Name: "custom"})
	h := Handler(config, true, "")
	catalog := Models{Providers: config.Providers}
	if got, err := catalog.Select(config.Defaults, "custom", ""); err == nil || got.Model != "" {
		t.Errorf("select inherited model: %+v, %v", got, err)
	}
	if got, err := catalog.Select(
		config.Defaults,
		"custom",
		"explicit",
	); err != nil ||
		got.Model != "explicit" {
		t.Fatalf("explicit select: %+v %v", got, err)
	}
	id := event.NewID()
	if w := post(
		t,
		h,
		"/v1/sessions",
		CreateRequest{ID: id, Provider: "custom"},
	); w.Code != http.StatusBadRequest {
		t.Errorf("create without model: %d %s", w.Code, w.Body)
	}
	if w := post(
		t,
		h,
		"/v1/sessions",
		CreateRequest{ID: id, Provider: "custom", Model: "explicit"},
	); w.Code != http.StatusOK {
		t.Fatalf("explicit create: %d %s", w.Code, w.Body)
	}
	s, _ := manager.Get(id)
	s.Claim("test")
	path := "/v1/sessions/" + id + "/settings"
	if w := post(t, h, path, event.Change{Provider: "codex"}); w.Code != http.StatusOK {
		t.Fatal(w.Body)
	}
	if w := post(t, h, path, event.Change{Provider: "custom"}); w.Code != http.StatusBadRequest {
		t.Errorf("configure without model: %d %s", w.Code, w.Body)
	}
	if w := post(
		t,
		h,
		path,
		event.Change{Provider: "custom", Model: "explicit"},
	); w.Code != http.StatusOK {
		t.Fatal(w.Body)
	}
	if got := settingsOf(t, manager, id); got.Model != "explicit" {
		t.Fatal(got)
	}
}
