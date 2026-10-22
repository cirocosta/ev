package cli

import (
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestRouterProvider(t *testing.T) {
	a, offered := testProviders(
		t,
		map[string]string{
			"models.json":                 `[{"id":"codex-only"}]`,
			"models-ai-model-router.json": `[{"id":"custom","context_tokens":345678,"vision":false},{"id":"zai-org/GLM-5.3-Flash","context_tokens":777777,"vision":false}]`,
		},
	)
	if len(offered) != 4 || offered[2].name != llm.RouterName {
		t.Fatalf("providers = %#v", offered)
	}
	defaults, err := resolve(offered, event.Settings{Provider: llm.RouterName})
	if err != nil || defaults.Model != llm.RouterDefaultModel {
		t.Fatalf("defaults = %+v, %v", defaults, err)
	}
	menu := catalog(offered, event.Settings{Provider: llm.RouterName, Model: "custom"})
	if menu[2].Models[0] != "custom" || slices.Contains(menu[2].Models, "codex-only") ||
		slices.Contains(menu[0].Models, "custom") {
		t.Fatalf("catalog = %+v", menu)
	}
	for _, c := range []struct {
		id     string
		window int
		vision *bool
	}{
		{"custom", 345678, new(false)}, {llm.RouterDefaultModel, 777777, new(false)}, {"zai-org/GLM-5.3", 1000000, new(false)}, {"unknown", 128000, nil},
	} {
		window, vision, _ := routerAPI().describe(routerAPI().models(a.paths.ConfigDir), "", c.id)
		if window != c.window || (vision == nil) != (c.vision == nil) ||
			(vision != nil && *vision != *c.vision) {
			t.Errorf("%s: %d, %v", c.id, window, vision)
		}
		runtime, err := offered[2].runtime(event.Settings{Model: c.id})
		if err != nil {
			t.Fatal(err)
		}
		native, ok := runtime.(agent.Native)
		if !ok || native.Window != c.window || native.Provider.Model() != c.id {
			t.Fatalf("runtime = %#v", runtime)
		}
	}
	a.io.Getenv = func(string) string { return "https://example.com" }
	if _, err := offered[2].runtime(event.Settings{Model: "custom"}); err == nil {
		t.Fatal("accepted external endpoint")
	}
}

func TestRouterCatalogKnownCapabilities(t *testing.T) {
	models := routerCatalog()
	if len(models) != 15 {
		t.Fatalf("known model count = %d", len(models))
	}
	window, vision, _ := routerAPI().describe(models, "", llm.RouterDefaultModel)
	if window != 1000000 || vision == nil || !*vision {
		t.Fatalf("default = %d, %v", window, vision)
	}
}

func TestRouterProviderReusesModel(t *testing.T) {
	_, offered := testProviders(t, nil)
	p := offered[2]
	first, err := p.runtime(event.Settings{Model: "custom"})
	if err != nil {
		t.Fatal(err)
	}
	for range 16 {
		t.Run("reuse", func(t *testing.T) {
			t.Parallel()
			next, err := p.runtime(event.Settings{Model: "custom"})
			if err != nil {
				t.Fatal(err)
			}
			if next.(agent.Native).Provider != first.(agent.Native).Provider {
				t.Fatal("constructed another provider for the same model")
			}
		})
	}
	other, err := p.runtime(event.Settings{Model: "other"})
	if err != nil {
		t.Fatal(err)
	}
	if other.(agent.Native).Provider == first.(agent.Native).Provider {
		t.Fatal("reused provider across models")
	}
}
