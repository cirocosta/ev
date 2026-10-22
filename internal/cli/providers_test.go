package cli

import (
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/providerconfig"
)

func testProviders(t *testing.T, files map[string]string) (*app, *providerconfig.Store) {
	t.Helper()
	dir := t.TempDir()
	for name, body := range files {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	a := &app{paths: paths{ConfigDir: dir}, io: IO{Getenv: func(string) string { return "" }}}
	return a, a.serviceStore()
}

func TestRuntimeSelection(t *testing.T) {
	a, store := testProviders(
		t,
		map[string]string{"models.json": `[{"id":"big","context_tokens":500000}]`},
	)
	for _, name := range []string{"", codexName} {
		got, err := a.serviceRuntime(store, event.Settings{Provider: name, Model: "big"})
		if err != nil {
			t.Fatal(err)
		}
		native := got.(agent.Native)
		if native.Provider.Model() != "big" || native.Window != 500000 {
			t.Errorf("provider %q = %#v", name, got)
		}
	}
	got, err := a.serviceRuntime(store, event.Settings{Provider: claude.Name, Model: "opus"})
	if err != nil || got != (claude.Runtime{Model: "opus"}) {
		t.Fatalf("claude=%#v, %v", got, err)
	}
	if _, err := a.serviceRuntime(store, event.Settings{Provider: "nope"}); err == nil {
		t.Fatal("unknown provider has a runtime")
	}
}

func TestRoutineProvidersAllowOnlyNativeCompletions(t *testing.T) {
	_, offered := testProviders(t, nil)
	for _, name := range []string{"", codexName} {
		p, err := routineProviders(offered, name)(event.Settings{Model: "cheap"})
		if err != nil || p.Model() != "cheap" {
			t.Fatalf("provider %q: %v, %v", name, p, err)
		}
	}
	for _, name := range []string{claude.Name, "missing"} {
		if _, err := routineProviders(offered, name)(event.Settings{Model: "cheap"}); err == nil {
			t.Fatalf("allowed non-native provider %q", name)
		}
	}
}

func TestDefaultsKeepModelsWithTheirProvider(t *testing.T) {
	for _, c := range []struct {
		env             map[string]string
		provider, model string
	}{
		{nil, "codex", "mine"},
		{map[string]string{"EV_PROVIDER": "codex"}, "codex", "mine"},
		{map[string]string{"EV_PROVIDER": "claude"}, "claude", claude.DefaultModel},
		{map[string]string{"EV_PROVIDER": "claude", "EV_MODEL": "opus"}, "claude", "opus"},
	} {
		a, store := testProviders(t, map[string]string{"settings.json": `{"model":"mine"}`})
		a.io.Getenv = func(k string) string { return c.env[k] }
		got, err := a.serviceDefaults(store)
		if err != nil || got.Provider != c.provider || got.Model != c.model {
			t.Errorf("env=%v got=%+v err=%v", c.env, got, err)
		}
	}
}

func TestCatalogKeepsModelsWithTheirProvider(t *testing.T) {
	a, store := testProviders(t, map[string]string{"settings.json": `{"model":"mine"}`})
	got, err := a.serviceCatalog(store)
	if err != nil {
		t.Fatal(err)
	}
	if got[0].Name != codexName || got[0].Models[0] != "mine" ||
		!slices.Contains(got[0].Models, defaultModel) {
		t.Fatalf("codex=%+v", got[0])
	}
	saveServices(t, store, func(c *providerconfig.Config) {
		c.Defaults.Work.Connection = claude.Name
		c.Defaults.Work.Model = "claude-x"
	})
	got, err = a.serviceCatalog(store)
	if err != nil {
		t.Fatal(err)
	}
	if got[0].Models[0] != defaultModel || slices.Contains(got[0].Models, "claude-x") {
		t.Errorf("codex=%+v", got[0])
	}
	if got[1].Models[0] != "claude-x" {
		t.Errorf("claude=%+v", got[1])
	}
}
