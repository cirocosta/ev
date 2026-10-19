package cli

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type namedProvider string

func (p namedProvider) Model() string { return string(p) }

func (namedProvider) Complete(context.Context, llm.Request, llm.Stream) (llm.Response, error) {
	return llm.Response{}, nil
}

func TestRuntimeSelection(t *testing.T) {
	dir := t.TempDir()
	models := `[{"id": "big", "context_tokens": 500000}]`
	if err := os.WriteFile(filepath.Join(dir, "models.json"), []byte(models), 0o600); err != nil {
		t.Fatal(err)
	}
	a := &app{paths: paths{ConfigDir: dir}}
	runtimes := a.runtimes(func(s event.Settings) (llm.Provider, error) {
		return namedProvider(s.Model), nil
	})
	for _, provider := range []string{"", codex} {
		got, err := runtimes(event.Settings{Provider: provider, Model: "big"})
		want := agent.Native{Provider: namedProvider("big"), Window: 500000}
		if err != nil || got != want {
			t.Errorf("provider %q = %#v, %v", provider, got, err)
		}
	}
	got, err := runtimes(event.Settings{Provider: claude.Name, Model: "opus"})
	if err != nil || got != (claude.Runtime{Model: "opus"}) {
		t.Errorf("claude = %#v, %v", got, err)
	}
	if _, err := runtimes(event.Settings{Provider: "nope"}); err == nil {
		t.Error("an unknown provider has a runtime")
	}
}

func TestDefaultsSelectProvider(t *testing.T) {
	p := paths{ConfigDir: t.TempDir()}
	env := func(vars map[string]string) func(string) string {
		return func(k string) string { return vars[k] }
	}
	if got := p.defaults(env(nil)); got.Provider != "" || got.Model != defaultModel {
		t.Errorf("defaults = %+v", got)
	}
	// codex is the provider of sessions that name none.
	if got := p.defaults(env(map[string]string{"EV_PROVIDER": codex})); got.Provider != "" {
		t.Errorf("codex defaults = %+v", got)
	}
	got := p.defaults(env(map[string]string{"EV_PROVIDER": claude.Name}))
	if got.Provider != claude.Name || got.Model != claude.DefaultModel {
		t.Errorf("claude defaults = %+v", got)
	}
	got = p.defaults(env(map[string]string{"EV_PROVIDER": claude.Name, "EV_MODEL": "opus"}))
	if got.Model != "opus" {
		t.Errorf("claude model = %+v", got)
	}
}

func TestCatalogKeepsModelsWithTheirProvider(t *testing.T) {
	p := paths{ConfigDir: t.TempDir()}
	catalog := p.catalog(event.Settings{Model: "mine"}, "cheap")
	if catalog[0].Name != codex ||
		!slices.Equal(catalog[0].Models, []string{"mine", defaultModel, "cheap"}) {
		t.Errorf("codex = %+v", catalog[0])
	}
	if catalog[1].Name != claude.Name || !slices.Equal(catalog[1].Models, claude.Models) {
		t.Errorf("claude = %+v", catalog[1])
	}
	catalog = p.catalog(event.Settings{Provider: claude.Name, Model: "claude-x"}, "cheap")
	if catalog[0].Models[0] != defaultModel || slices.Contains(catalog[0].Models, "claude-x") {
		t.Errorf("codex = %+v", catalog[0])
	}
	if catalog[1].Models[0] != "claude-x" {
		t.Errorf("claude = %+v", catalog[1])
	}
}
