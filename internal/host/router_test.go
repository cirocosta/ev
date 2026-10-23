package host

import (
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/catalog"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/providerconfig"
)

func TestRouterProvider(t *testing.T) {
	a, store := testProviders(t, map[string]string{
		"models.json":                 `[{"id":"codex-only"}]`,
		"models-ai-model-router.json": `[{"id":"custom","context_tokens":345678,"vision":false},{"id":"zai-org/GLM-5.3-Flash","context_tokens":777777,"vision":false}]`,
	})
	a.io.Getenv = func(k string) string {
		if k == "AI_MODEL_ROUTER_KEY" {
			return "fixture"
		}
		return ""
	}
	saveServices(t, store, func(c *providerconfig.Config) {
		c.Defaults.Work.Connection = llm.RouterName
		c.Defaults.Work.Model = "custom"
	})
	menu, err := a.serviceCatalog(store)
	if err != nil {
		t.Fatal(err)
	}
	if len(menu) != 4 || menu[2].Name != llm.RouterName {
		t.Fatalf("catalog=%+v", menu)
	}
	if menu[2].Models[0] != "custom" || slices.Contains(menu[2].Models, "codex-only") ||
		slices.Contains(menu[0].Models, "custom") {
		t.Fatalf("catalog=%+v", menu)
	}
	for _, c := range []struct {
		id     string
		window int
		vision *bool
	}{
		{"custom", 345678, new(false)}, {llm.RouterDefaultModel, 777777, new(false)}, {"zai-org/GLM-5.3", 1000000, new(false)}, {"unknown", 128000, nil},
	} {
		p, _ := catalog.ByAdapter("router")
		window, vision, _ := p.Describe(p.Catalog(a.paths.ConfigDir), "", c.id)
		if window != c.window || (vision == nil) != (c.vision == nil) ||
			(vision != nil && *vision != *c.vision) {
			t.Errorf("%s: %d %v", c.id, window, vision)
		}
		runtime, err := a.serviceRuntime(
			store,
			event.Settings{Provider: llm.RouterName, Model: c.id},
		)
		if err != nil {
			t.Fatal(err)
		}
		native := runtime.(agent.Native)
		if native.Window != c.window || native.Provider.Model() != c.id {
			t.Fatalf("runtime=%#v", runtime)
		}
	}
	a.io.Getenv = func(k string) string {
		switch k {
		case "EV_ROUTER_URL":
			return "https://example.com"
		case "AI_MODEL_ROUTER_KEY":
			return "fixture"
		default:
			return ""
		}
	}
	if _, err := a.serviceRuntime(
		store,
		event.Settings{Provider: llm.RouterName, Model: "custom"},
	); err == nil {
		t.Fatal("accepted external fixture endpoint")
	}
}

func TestRouterCatalogKnownCapabilities(t *testing.T) {
	p, _ := catalog.ByAdapter("router")
	models := p.Models
	if len(models) != 15 {
		t.Fatalf("known models=%d", len(models))
	}
	window, vision, _ := p.Describe(models, "", llm.RouterDefaultModel)
	if window != 1000000 || vision == nil || !*vision {
		t.Fatalf("default=%d %v", window, vision)
	}
}
