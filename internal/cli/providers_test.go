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

func testProviders(t *testing.T, files map[string]string) (*app, []provider) {
	t.Helper()
	dir := t.TempDir()
	for name, body := range files {
		if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	a := &app{paths: paths{ConfigDir: dir}}
	codex := func(s event.Settings) (llm.Provider, error) { return namedProvider(s.Model), nil }
	return a, a.providers(codex, "cheap")
}

func TestRuntimeSelection(t *testing.T) {
	_, offered := testProviders(t, map[string]string{
		"models.json": `[{"id": "big", "context_tokens": 500000}]`,
	})
	run := runtimes(offered)
	for _, name := range []string{"", codexName} {
		got, err := run(event.Settings{Provider: name, Model: "big"})
		want := agent.Native{Provider: namedProvider("big"), Window: 500000}
		if err != nil || got != want {
			t.Errorf("provider %q = %#v, %v", name, got, err)
		}
	}
	got, err := run(event.Settings{Provider: claude.Name, Model: "opus"})
	if err != nil || got != (claude.Runtime{Model: "opus"}) {
		t.Errorf("claude = %#v, %v", got, err)
	}
	if _, err := run(event.Settings{Provider: "nope"}); err == nil {
		t.Error("an unknown provider has a runtime")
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
	env := func(vars map[string]string) func(string) string {
		return func(k string) string { return vars[k] }
	}
	_, offered := testProviders(t, nil)
	a, _ := testProviders(t, map[string]string{"settings.json": `{"model": "mine"}`})
	for _, c := range []struct {
		env  map[string]string
		want event.Settings
	}{
		{nil, event.Settings{Model: "mine"}},
		// codex is the provider of sessions that name none.
		{map[string]string{"EV_PROVIDER": codexName}, event.Settings{Model: "mine"}},
		// the file's model is a codex model, not one of claude's.
		{map[string]string{"EV_PROVIDER": claude.Name}, event.Settings{Provider: claude.Name, Model: claude.DefaultModel}},
		{
			map[string]string{"EV_PROVIDER": claude.Name, "EV_MODEL": "opus"},
			event.Settings{Provider: claude.Name, Model: "opus"},
		},
	} {
		got, err := resolve(offered, a.paths.defaults(env(c.env)))
		if err != nil || got.Provider != c.want.Provider || got.Model != c.want.Model {
			t.Errorf("%v: %+v, %v", c.env, got, err)
		}
	}
	empty, _ := testProviders(t, nil)
	if got, _ := resolve(offered, empty.paths.defaults(env(nil))); got.Model != defaultModel {
		t.Errorf("no settings = %+v", got)
	}
	if _, err := resolve(offered, event.Settings{Provider: "nope"}); err == nil {
		t.Error("an unknown default provider was accepted")
	}
}

func TestCatalogKeepsModelsWithTheirProvider(t *testing.T) {
	_, offered := testProviders(t, nil)
	got := catalog(offered, event.Settings{Model: "mine"})
	if got[0].Name != codexName ||
		!slices.Equal(got[0].Models, []string{"mine", defaultModel, "cheap"}) {
		t.Errorf("codex = %+v", got[0])
	}
	if got[1].Name != claude.Name || !slices.Equal(got[1].Models, claude.Models) {
		t.Errorf("claude = %+v", got[1])
	}
	got = catalog(offered, event.Settings{Provider: claude.Name, Model: "claude-x"})
	if got[0].Models[0] != defaultModel || slices.Contains(got[0].Models, "claude-x") {
		t.Errorf("codex = %+v", got[0])
	}
	if got[1].Models[0] != "claude-x" {
		t.Errorf("claude = %+v", got[1])
	}
}
