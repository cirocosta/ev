package server

import (
	"bytes"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/providerconfig"
)

func providerRequest(
	t *testing.T,
	h http.Handler,
	method, path string,
	body any,
	token string,
) *httptest.ResponseRecorder {
	t.Helper()
	data, err := json.Marshal(body)
	if err != nil {
		t.Fatal(err)
	}
	r := httptest.NewRequest(method, path, bytes.NewReader(data))
	if token != "" {
		r.Header.Set("Authorization", "Bearer "+token)
	}
	w := httptest.NewRecorder()
	h.ServeHTTP(w, r)
	return w
}

func providerFixture(t *testing.T) (*providerconfig.Store, providerconfig.Config) {
	t.Helper()
	c := providerconfig.Config{
		Connections: []providerconfig.Connection{
			{ID: "chat", Name: "Private", Adapter: "chat", BaseURL: "https://private.example/v1"},
		},
		Defaults: providerconfig.Defaults{
			Work: providerconfig.Assignment{Connection: "chat", Model: "custom", Enabled: true},
		},
	}
	return providerconfig.New(t.TempDir(), t.TempDir(), func(string) string { return "" }, c), c
}

func TestProviderSettingsBoundariesAndDiscovery(t *testing.T) {
	store, c := providerFixture(t)
	if err := store.SetAuth(
		providerRevision(t, store),
		"chat",
		"key",
		"secret-sentinel",
	); err != nil {
		t.Fatal(err)
	}
	local := Handler(Config{ProviderSettings: store}, true, "")
	remote := Handler(Config{ProviderSettings: store}, false, "token")
	for _, method := range []string{"GET", "PUT"} {
		w := providerRequest(t, remote, method, "/v1/provider-settings", nil, "")
		if w.Code != 401 {
			t.Fatalf("unauthenticated %s: %d", method, w.Code)
		}
	}
	for _, tc := range []struct{ method, path string }{{"PUT", "/v1/provider-settings"}, {"POST", "/v1/provider-settings/chat/key"}, {"DELETE", "/v1/provider-settings/chat/key"}} {
		w := providerRequest(t, remote, tc.method, tc.path, nil, "token")
		if w.Code != 403 {
			t.Fatalf("remote %s: %d %s", tc.path, w.Code, w.Body)
		}
	}
	w := providerRequest(t, remote, "GET", "/v1/provider-settings", nil, "token")
	var snapshot ProviderSettings
	if err := json.Unmarshal(w.Body.Bytes(), &snapshot); err != nil {
		t.Fatal(err)
	}
	if w.Code != 200 || snapshot.CanManage || !snapshot.CanSetDefaults {
		t.Fatalf("remote settings: %d %s", w.Code, w.Body)
	}
	if strings.Contains(w.Body.String(), "secret-sentinel") {
		t.Fatal("key leaked")
	}
	w = providerRequest(t, local, "GET", "/v1/info", nil, "")
	if w.Code != 200 || strings.Contains(w.Body.String(), "private.example") ||
		strings.Contains(w.Body.String(), "secret-sentinel") ||
		!strings.Contains(w.Body.String(), "provider-settings") {
		t.Fatalf("discovery: %d %s", w.Code, w.Body)
	}
	c.Defaults.Work.Model = "changed"
	request := ProviderDefaultsRequest{Revision: snapshot.Revision, Defaults: c.Defaults}
	var wg sync.WaitGroup
	results := make(chan int, 2)
	for range 2 {
		wg.Add(1)
		go func() {
			defer wg.Done()
			results <- providerRequest(t, remote, "PUT", "/v1/provider-defaults", request, "token").Code
		}()
	}
	wg.Wait()
	close(results)
	counts := map[int]int{}
	for code := range results {
		counts[code]++
	}
	if counts[200] != 1 || counts[409] != 1 {
		t.Fatalf("concurrent saves: %v", counts)
	}
}

func TestDynamicProviderCallbacks(t *testing.T) {
	manager, _ := newManager(t)
	config := providersConfig(manager, t.TempDir())
	model := "dynamic-a"
	config.CurrentDefaults = func() (event.Settings, error) {
		return event.Settings{Provider: "codex", Model: model, Permissions: event.FullAccess}, nil
	}
	broken := false
	config.CurrentProviders = func() ([]Provider, error) {
		if broken {
			return nil, errors.New("secret-path")
		}
		return []Provider{{Name: "codex", Models: []string{model}}}, nil
	}
	h := Handler(config, true, "")
	for _, name := range []string{"dynamic-a", "dynamic-b"} {
		model = name
		id := event.NewID()
		w := post(t, h, "/v1/sessions", CreateRequest{ID: id})
		if w.Code != 200 {
			t.Fatalf("create: %d %s", w.Code, w.Body)
		}
		if got := settingsOf(t, manager, id); got.Model != name {
			t.Fatalf("settings: %+v", got)
		}
		w = providerRequest(t, h, "GET", "/v1/models", nil, "")
		if !strings.Contains(w.Body.String(), name) {
			t.Fatalf("catalog: %s", w.Body)
		}
	}
	broken = true
	for _, path := range []string{"/v1/models", "/v1/sessions"} {
		method := "GET"
		if path == "/v1/sessions" {
			method = "POST"
		}
		w := providerRequest(t, h, method, path, CreateRequest{ID: event.NewID()}, "")
		if w.Code != 503 || strings.Contains(w.Body.String(), "secret-path") {
			t.Fatalf("callback failure: %d %s", w.Code, w.Body)
		}
	}
}

func TestDynamicProjectDefaults(t *testing.T) {
	model := "first"
	h := handler{config: Config{CurrentDefaults: func() (event.Settings, error) {
		return event.Settings{
			Provider:    "chat",
			Model:       model,
			Effort:      "low",
			Permissions: event.FullAccess,
		}, nil
	}}}
	h.config.Providers = []Provider{{Name: "chat", Models: []string{"first"}}}
	for _, want := range []string{"first", "second"} {
		model = want
		settings, err := h.projectDefaults(event.Settings{})
		if err != nil || settings.Model != want || settings.Provider != "chat" {
			t.Fatalf("project defaults: %+v, %v", settings, err)
		}
	}
	h.config.CurrentDefaults = func() (event.Settings, error) { return event.Settings{}, errors.New("private path") }
	if _, err := h.projectDefaults(
		event.Settings{},
	); err == nil ||
		strings.Contains(err.Error(), "private path") {
		t.Fatalf("project callback failure: %v", err)
	}
}

func TestProviderSettingsInvalidAndUnavailable(t *testing.T) {
	store, _ := providerFixture(t)
	h := Handler(Config{ProviderSettings: store}, true, "")
	for _, body := range []string{`{"secret-sentinel":true}`, `{} {}`, `{"config":{"connections":[],"defaults":{}}}`} {
		r := httptest.NewRequest("PUT", "/v1/provider-settings", strings.NewReader(body))
		w := httptest.NewRecorder()
		h.ServeHTTP(w, r)
		if w.Code != 400 || strings.Contains(w.Body.String(), "secret-sentinel") {
			t.Fatalf("invalid body: %d %s", w.Code, w.Body)
		}
	}
	old := Handler(Config{}, true, "")
	if w := providerRequest(t, old, "GET", "/v1/provider-settings", nil, ""); w.Code != 404 {
		t.Fatalf("old server: %d", w.Code)
	}
}

func TestProviderAuthRejectsStaleDestination(t *testing.T) {
	store, config := providerFixture(t)
	original, err := store.Read()
	if err != nil {
		t.Fatal(err)
	}
	config.Connections[0].BaseURL = "https://other.example/v1"
	saved, err := store.Save(original.Revision, config)
	if err != nil {
		t.Fatal(err)
	}
	h := Handler(Config{ProviderSettings: store}, true, "")
	for _, method := range []string{"POST", "DELETE"} {
		w := providerRequest(
			t,
			h,
			method,
			"/v1/provider-settings/chat/key",
			map[string]string{
				"revision": original.Revision,
				"source":   "key",
				"key":      "stale-secret",
			},
			"",
		)
		if w.Code != 409 {
			t.Fatalf("stale %s: %d %s", method, w.Code, w.Body)
		}
	}
	if _, err := store.Key("chat"); err == nil {
		t.Fatal("stale key was installed at new destination")
	}
	w := providerRequest(
		t,
		h,
		"POST",
		"/v1/provider-settings/chat/key",
		map[string]string{"revision": saved.Revision, "source": "key", "key": "current-secret"},
		"",
	)
	if w.Code != 200 {
		t.Fatalf("current key: %d %s", w.Code, w.Body)
	}
	if key, err := store.Key("chat"); err != nil || key != "current-secret" {
		t.Fatalf("key=%q err=%v", key, err)
	}
}
