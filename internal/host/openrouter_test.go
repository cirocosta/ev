package host

import (
	"io"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/catalog"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestOpenRouterProvider(t *testing.T) {
	var listings atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/models" {
			listings.Add(1)
			_, _ = io.WriteString(
				w,
				`{"data":[{"id":"listed/model","context_length":333333,"architecture":{"input_modalities":["text"]}}]}`,
			)
			return
		}
		http.NotFound(w, r)
	}))
	t.Cleanup(server.Close)
	a, offered := testProviders(t, map[string]string{
		"models-openrouter.json": `[{"id":"custom/model","context_tokens":222222}]`,
	})
	a.io.Getenv = func(name string) string {
		if name == "EV_OPENROUTER_URL" {
			return server.URL + "/v1"
		}
		if name == "OPENROUTER_API_KEY" {
			return "fixture"
		}
		return ""
	}
	config, err := offered.Config()
	if err != nil {
		t.Fatal(err)
	}
	p, err := serviceConnection(config, llm.OpenRouterName, "session")
	if err != nil || serviceModel(p) != llm.OpenRouterDefaultModel ||
		!slices.Contains(p.Models, "custom/model") || p.Models[0] != llm.OpenRouterDefaultModel {
		t.Fatalf("provider = %+v, %v", p, err)
	}
	for _, c := range []struct {
		id     string
		window int
		vision *bool
	}{
		{llm.OpenRouterDefaultModel, 1048576, new(true)},
		{"z-ai/glm-5.3", 1048576, new(false)},
		{"custom/model", 222222, nil},
		{"listed/model", 333333, new(false)},
		{"unlisted/model", 128000, nil},
	} {
		runtime, err := a.serviceRuntime(
			offered,
			event.Settings{Provider: llm.OpenRouterName, Model: c.id},
		)
		if err != nil {
			t.Fatal(err)
		}
		native, ok := runtime.(agent.Native)
		if !ok || native.Window != c.window || native.Provider.Model() != c.id {
			t.Errorf("%s: runtime = %#v", c.id, runtime)
		}
	}
	// one listing serves every unknown model.
	if n := listings.Load(); n != 1 {
		t.Errorf("listings = %d", n)
	}
}

func TestOpenRouterLookupFailureKeepsDefaults(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		http.Error(w, "down", http.StatusBadGateway)
	}))
	t.Cleanup(server.Close)
	lookup := catalog.Lister(llm.OpenRouterModels, "test")
	if m, answered := lookup(server.URL, "any/model"); answered || m.ContextTokens != 0 {
		t.Fatalf("lookup = %+v, %v", m, answered)
	}
	window, vision, known := (catalog.Provider{Lookup: lookup}).Describe(
		nil,
		server.URL,
		"any/model",
	)
	if window != catalog.DefaultWindow || vision != nil || known {
		t.Fatalf("describe = %d, %v", window, vision)
	}
}

// a failed listing must not fail the turn or pin its fallback window:
// the next runtime for the same model asks again and gets the real one.
func TestOpenRouterLookupFailureDoesNotPinWindow(t *testing.T) {
	var up atomic.Bool
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		if !up.Load() {
			http.Error(w, "down", http.StatusBadGateway)
			return
		}
		_, _ = io.WriteString(
			w,
			`{"data":[{"id":"listed/model","context_length":333333,"architecture":{"input_modalities":["text"]}}]}`,
		)
	}))
	t.Cleanup(server.Close)
	a, offered := testProviders(t, nil)
	a.io.Getenv = func(name string) string {
		switch name {
		case "EV_OPENROUTER_URL":
			return server.URL + "/v1"
		case "OPENROUTER_API_KEY":
			return "fixture"
		default:
			return ""
		}
	}
	settings := event.Settings{Provider: llm.OpenRouterName, Model: "listed/model"}
	runtime, err := a.serviceRuntime(offered, settings)
	if err != nil {
		t.Fatal(err)
	}
	if native := runtime.(agent.Native); native.Window != catalog.DefaultWindow {
		t.Fatalf("fallback window = %d", native.Window)
	}
	up.Store(true)
	runtime, err = a.serviceRuntime(offered, settings)
	if err != nil {
		t.Fatal(err)
	}
	if native := runtime.(agent.Native); native.Window != 333333 {
		t.Fatalf("window after recovery = %d", native.Window)
	}
}

func TestOpenRouterRejectsExternalOverride(t *testing.T) {
	a, offered := testProviders(t, nil)
	a.io.Getenv = func(name string) string {
		if name == "EV_OPENROUTER_URL" {
			return "https://example.com/v1"
		}
		return ""
	}
	_, err := a.serviceRuntime(
		offered,
		event.Settings{Provider: llm.OpenRouterName, Model: llm.OpenRouterDefaultModel},
	)
	if err == nil || !strings.Contains(err.Error(), "EV_OPENROUTER_URL") {
		t.Fatal(err)
	}
}
