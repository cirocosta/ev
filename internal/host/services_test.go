package host

import (
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/providerconfig"
)

func serviceApp(t *testing.T) (*app, *providerconfig.Store) {
	t.Helper()
	home := t.TempDir()
	a := &app{
		paths: paths{
			ConfigDir: home,
			CodexHome: filepath.Join(home, "codex"),
			State:     filepath.Join(home, "state"),
		},
		io: IO{Getenv: func(string) string { return "" }},
	}
	return a, a.serviceStore()
}

func saveServices(t *testing.T, s *providerconfig.Store, edit func(*providerconfig.Config)) {
	t.Helper()
	snapshot, err := s.Read()
	if err != nil {
		t.Fatal(err)
	}
	edit(&snapshot.Config)
	if _, err = s.Save(snapshot.Revision, snapshot.Config); err != nil {
		t.Fatal(err)
	}
}

func TestServiceSeedDefaultBackgroundBudget(t *testing.T) {
	_, s := serviceApp(t)
	got, err := s.Config()
	if err != nil {
		t.Fatal(err)
	}
	if got.Defaults.Background.Budget != 120 {
		t.Fatalf("background budget = %d, want 120", got.Defaults.Background.Budget)
	}
	if got.Defaults.Decisions.Budget != 20 {
		t.Fatalf("decisions budget = %d, want 20", got.Defaults.Decisions.Budget)
	}
}

func TestServiceSeedPreservesLegacyDefaults(t *testing.T) {
	a, _ := serviceApp(t)
	if err := os.WriteFile(
		filepath.Join(a.paths.ConfigDir, "settings.json"),
		[]byte(
			`{"provider":"openrouter","model":"mine","effort":"high","routines":{"provider":"openrouter","model":"cheap","budget":7,"jev":{"on":true,"budget":3}}}`,
		),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	// seeding happens when the store is constructed, not when it is first read.
	s := a.serviceStore()
	got, err := s.Config()
	if err != nil {
		t.Fatal(err)
	}
	if got.Defaults.Work.Connection != "openrouter" || got.Defaults.Work.Model != "mine" ||
		got.Defaults.Background.Model != "cheap" || got.Defaults.Background.Connection != "openrouter" ||
		got.Defaults.Background.Budget != 7 ||
		got.Defaults.Decisions.Budget != 3 ||
		!got.Defaults.Decisions.Enabled {
		t.Fatalf("seed = %+v", got.Defaults)
	}
	if _, err := os.Stat(filepath.Join(a.paths.ConfigDir, "providers.json")); !os.IsNotExist(err) {
		t.Fatalf("read wrote configuration: %v", err)
	}
}

func TestBackgroundUsesAssignedTextProvider(t *testing.T) {
	a, s := serviceApp(t)
	var calls atomic.Int32
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		if r.URL.Path != "/v1/chat/completions" ||
			r.Header.Get("Authorization") != "Bearer fixture" {
			t.Errorf("request %s, auth present %v", r.URL.Path, r.Header.Get("Authorization") != "")
		}
		var body struct {
			Model string `json:"model"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		if body.Model != "flash" {
			t.Errorf("model=%s", body.Model)
		}
		w.Header().Set("Content-Type", "text/event-stream")
		_, _ = fmt.Fprint(
			w,
			"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"summary\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
		)
	}))
	defer endpoint.Close()
	saveServices(t, s, func(c *providerconfig.Config) {
		c.Connections = append(
			c.Connections,
			providerconfig.Connection{
				ID:      "cheap",
				Name:    "Cheap",
				Adapter: "chat",
				BaseURL: endpoint.URL + "/v1",
				Models:  []string{"flash"},
			},
		)
		c.Defaults.Background.Connection = "cheap"
		c.Defaults.Background.Model = "flash"
	})
	if err := s.SetAuth(providerRevision(t, s), "cheap", "key", "fixture"); err != nil {
		t.Fatal(err)
	}
	work, err := a.serviceDefaults(s)
	if err != nil {
		t.Fatal(err)
	}
	if work.Provider != "codex" || work.Model != defaultModel {
		t.Fatalf("work=%+v", work)
	}
	p, err := a.backgroundProvider(s)
	if err != nil {
		t.Fatal(err)
	}
	answer, err := p.Complete(
		t.Context(),
		llm.Request{Messages: []llm.Message{{Role: llm.User, Text: "summarize"}}},
		nil,
	)
	if err != nil || answer.Message.Text != "summary" || calls.Load() != 1 {
		t.Fatalf("response=%+v calls=%d err=%v", answer, calls.Load(), err)
	}
}

func TestServiceSelectionPinnedUntilNextTurn(t *testing.T) {
	a, s := serviceApp(t)
	makeServer := func(label string) *httptest.Server {
		return httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
			w.Header().Set("Content-Type", "text/event-stream")
			_, _ = fmt.Fprintf(
				w,
				"data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":%q}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
				label,
			)
		}))
	}
	first, second := makeServer("first"), makeServer("second")
	defer first.Close()
	defer second.Close()
	saveServices(t, s, func(c *providerconfig.Config) {
		c.Connections = append(
			c.Connections,
			providerconfig.Connection{
				ID:      "custom",
				Name:    "Custom",
				Adapter: "chat",
				BaseURL: first.URL,
				Models:  []string{"model"},
			},
		)
	})
	if err := s.SetAuth(providerRevision(t, s), "custom", "key", "fixture"); err != nil {
		t.Fatal(err)
	}
	settings := event.Settings{Provider: "custom", Model: "model"}
	old, err := a.serviceRuntime(s, settings)
	if err != nil {
		t.Fatal(err)
	}
	saveServices(t, s, func(c *providerconfig.Config) {
		for i := range c.Connections {
			if c.Connections[i].ID == "custom" {
				c.Connections[i].BaseURL = second.URL
			}
		}
	})
	if _, err := a.serviceRuntime(s, settings); err == nil {
		t.Fatal("endpoint edit reused credentials without confirmation")
	}
	if err := s.SetAuth(providerRevision(t, s), "custom", "key", "fixture"); err != nil {
		t.Fatal(err)
	}
	next, err := a.serviceRuntime(s, settings)
	if err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		runtime agent.Runtime
		want    string
	}{{old, "first"}, {next, "second"}} {
		got, err := c.runtime.(agent.Native).Provider.Complete(
			t.Context(),
			llm.Request{Messages: []llm.Message{{Role: llm.User, Text: "hello"}}},
			nil,
		)
		if err != nil || got.Message.Text != c.want {
			t.Fatalf("got %q err=%v want=%q", got.Message.Text, err, c.want)
		}
	}
}

func TestBackgroundMissingKeyDoesNotFallback(t *testing.T) {
	a, s := serviceApp(t)
	saveServices(t, s, func(c *providerconfig.Config) {
		c.Defaults.Background.Connection = "openrouter"
		c.Defaults.Background.Model = "flash"
	})
	if _, err := a.backgroundProvider(s); err == nil {
		t.Fatal("missing key silently accepted")
	}
}

func TestServiceDefaultsActivateWithoutChangingExistingSettings(t *testing.T) {
	a, s := serviceApp(t)
	before, err := a.serviceDefaults(s)
	if err != nil {
		t.Fatal(err)
	}
	saveServices(
		t,
		s,
		func(c *providerconfig.Config) { c.Defaults.Work.Connection = "claude"; c.Defaults.Work.Model = "opus" },
	)
	after, err := a.serviceDefaults(s)
	if err != nil {
		t.Fatal(err)
	}
	if before.Provider != "codex" || before.Model != defaultModel || after.Provider != "claude" ||
		after.Model != "opus" {
		t.Fatalf("before=%+v after=%+v", before, after)
	}
	// the empty provider in historical settings means Codex, not the new work default.
	if _, err := a.serviceRuntime(s, event.Settings{Model: defaultModel}); err != nil {
		t.Fatal(err)
	}
}

func TestSubscriptionLogoutAppliesToWorkAndBothAudioRoles(t *testing.T) {
	a, s := serviceApp(t)
	if err := s.SetAuth(providerRevision(t, s), "codex", "logged-out", ""); err != nil {
		t.Fatal(err)
	}
	if _, err := a.serviceRuntime(s, event.Settings{Model: defaultModel}); err == nil {
		t.Fatal("work ignored logout")
	}
	for _, role := range []string{"realtime", "dictation"} {
		if _, err := serviceAudio(s, role); err == nil {
			t.Fatalf("%s ignored logout", role)
		}
	}
	if err := s.SetAuth(providerRevision(t, s), "codex", "auto", ""); err != nil {
		t.Fatal(err)
	}
	if _, err := a.serviceRuntime(s, event.Settings{Model: defaultModel}); err != nil {
		t.Fatal(err)
	}
	for _, role := range []string{"realtime", "dictation"} {
		if _, err := serviceAudio(s, role); err != nil {
			t.Fatalf("%s did not reconnect: %v", role, err)
		}
	}
	saveServices(t, s, func(c *providerconfig.Config) {
		c.Defaults.Dictation.Enabled = false
		c.Defaults.Realtime.Enabled = false
	})
	for _, role := range []string{"realtime", "dictation"} {
		if _, err := serviceAudio(s, role); err == nil {
			t.Fatalf("%s ignored disabled role", role)
		}
	}
}
