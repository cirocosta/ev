package catalog

import (
	"context"
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func writeFile(t *testing.T, dir, name, body string) {
	t.Helper()
	if err := os.WriteFile(filepath.Join(dir, name), []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
}

func TestOverridesReadsPerProviderFiles(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, dir, "models-openrouter.json", `[{"id":"custom/model","context_tokens":222222}]`)
	p, _ := ByID("openrouter")
	got := p.Overrides(dir)
	if len(got) != 1 || got[0].ID != "custom/model" || got[0].ContextTokens != 222222 {
		t.Fatalf("overrides = %+v", got)
	}
	if got := p.Overrides(dir); len(got) != 1 {
		t.Fatalf("second read = %+v", got)
	}
	unknown := Provider{ID: "no-such"}
	if got := unknown.Overrides(dir); got != nil {
		t.Fatalf("missing file = %+v", got)
	}
}

func TestOverridesCodexUsesModelsJSON(t *testing.T) {
	dir := t.TempDir()
	writeFile(
		t,
		dir,
		"models.json",
		`[{"id":"big","context_tokens":500000,"auto_compact_tokens":400000}]`,
	)
	p, _ := ByID("codex")
	got := p.Overrides(dir)
	if len(got) != 1 || got[0].ID != "big" || got[0].ContextTokens != 500000 ||
		got[0].AutoCompactTokens != 400000 {
		t.Fatalf("overrides = %+v", got)
	}
}

// a generic chat connection that happens to be named codex must keep
// reading its own models-codex.json, not the codex adapter's models.json.
func TestCustomChatConnectionNamedCodexKeepsOwnFile(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, dir, "models.json", `[{"id":"builtin","context_tokens":111111}]`)
	writeFile(t, dir, "models-codex.json", `[{"id":"custom","context_tokens":222222}]`)
	custom := Provider{ID: "codex"}
	got := custom.Overrides(dir)
	if len(got) != 1 || got[0].ID != "custom" || got[0].ContextTokens != 222222 {
		t.Fatalf("custom overrides = %+v", got)
	}
	builtin, _ := ByID("codex")
	if got := builtin.Overrides(dir); len(got) != 1 || got[0].ID != "builtin" {
		t.Fatalf("builtin overrides = %+v", got)
	}
}

func TestCatalogMergeKeepsBuiltinAndAppliesOverrides(t *testing.T) {
	dir := t.TempDir()
	writeFile(
		t,
		dir,
		"models-openrouter.json",
		`[{"id":"z-ai/glm-5.3","context_tokens":999999},{"id":"custom/model","context_tokens":222222}]`,
	)
	p, _ := ByID("openrouter")
	got := p.Catalog(dir)
	if len(got) != 11 {
		t.Fatalf("catalog=%+v", got)
	}
	i := slices.IndexFunc(got, func(m Model) bool { return m.ID == "z-ai/glm-5.3" })
	if i < 0 || got[i].ContextTokens != 999999 || got[i].Vision == nil || *got[i].Vision {
		t.Fatalf("overridden model=%+v", got[i])
	}
	if got[0].Vision == nil || !*got[0].Vision {
		t.Fatalf("untouched model=%+v", got[0])
	}
}

func TestCatalogDoesNotMutateBuiltInModels(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, dir, "models-openrouter.json", `[{"id":"z-ai/glm-5.3","context_tokens":999999}]`)
	p, _ := ByID("openrouter")
	before := slices.Clone(p.Models)
	_ = p.Catalog(dir)
	if !slices.EqualFunc(p.Models, before, func(a, b Model) bool {
		return a.ID == b.ID && a.ContextTokens == b.ContextTokens &&
			(a.Vision == nil) == (b.Vision == nil) && (a.Vision == nil || *a.Vision == *b.Vision)
	}) {
		t.Fatalf("input mutated: %+v", p.Models)
	}
	fresh, _ := ByID("openrouter")
	if fresh.Models[1].ContextTokens != 1048576 {
		t.Fatalf("builtin mutated: %+v", fresh.Models[1])
	}
}

func TestDescribeKnownCases(t *testing.T) {
	p, _ := ByID("openrouter")
	cat := []Model{
		{ID: "known/model", ContextTokens: 200000, Vision: new(false)},
	}
	if w, v, known := p.Describe(cat, "", "known/model"); w != 200000 || v == nil || *v || !known {
		t.Fatalf("catalog hit = %d %v %v", w, v, known)
	}
	if w, v, known := p.Describe(nil, "", "any"); w != DefaultWindow || v != nil || !known {
		t.Fatalf("no lookup = %d %v %v", w, v, known)
	}
}

func TestBudgetKeepsBuiltinMembershipSeparate(t *testing.T) {
	dir := t.TempDir()
	writeFile(t, dir, "models.json", `[{"id":"other","context_tokens":500000}]`)
	p, _ := ByID("codex")
	// an override window must not make an unknown model known: no 90% share.
	if window, threshold := p.Budget(dir, "other"); window != 500000 || threshold != 0 {
		t.Fatalf("unknown with override = (%d, %d)", window, threshold)
	}
	if window, threshold := p.Budget(dir, "gpt-6.1-sol"); window != 500000 || threshold != 450000 {
		t.Fatalf("known = (%d, %d)", window, threshold)
	}
}

func TestListerCachesPerBase(t *testing.T) {
	var calls int
	list := func(_ context.Context, base, _ string) ([]llm.ModelInfo, error) {
		calls++
		if base == "" {
			return nil, nil
		}
		return []llm.ModelInfo{{ID: "a/model", ContextTokens: 1000, Vision: true}}, nil
	}
	lookup := Lister(list, "test")
	if m, answered := lookup(
		"https://x.example",
		"a/model",
	); !answered || m.ContextTokens != 1000 ||
		!*m.Vision {
		t.Fatalf("first = %+v, %v", m, answered)
	}
	if _, answered := lookup("https://y.example", "a/model"); !answered || calls != 2 {
		t.Fatalf("second base did not fetch separately, calls=%d", calls)
	}
	if _, answered := lookup("https://x.example", "b/model"); !answered || calls != 2 {
		t.Fatalf("repeat base refetched, calls=%d", calls)
	}
}
