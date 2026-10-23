// Package catalog holds what ev knows about each provider's models: the
// menu a client picks from, the context window and image support of
// each model, and how a live model list may refine both. The built-in
// catalogs are dated snapshots; the user's models files extend and
// override them.
package catalog

import (
	"context"
	"slices"

	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/llm"
)

// DefaultWindow is the context window of models no catalog describes.
const DefaultWindow = 128000

// Model is what ev knows of one model.
type Model struct {
	ID            string `json:"id"`
	ContextTokens int    `json:"context_tokens"`
	Vision        *bool  `json:"vision"`
	// AutoCompactTokens caps the compaction threshold of a codex model.
	AutoCompactTokens int `json:"auto_compact_tokens"`
}

// Provider is a completion provider and what ev knows of its models.
type Provider struct {
	// ID names the provider in settings; Label names it to people.
	ID, Label string
	// Adapter is the transport the provider runs on.
	Adapter string
	// Base is the API prefix; BaseEnv may point it at a loopback fixture.
	Base, BaseEnv string
	// Default is the model a new selection starts from.
	Default string
	// Auth tells a rejected request where its key should come from;
	// credentials themselves come from providerconfig.
	Auth llm.ChatAuth
	// Headers attribute requests to ev, as OpenRouter recommends.
	Headers map[string]string
	// overrideFile names the user's override file when it does not
	// follow the models-<id>.json pattern; empty uses the pattern.
	overrideFile string
	// Models is the built-in catalog. For chat providers it is also the
	// menu; codex builds its menu in cli and uses this as metadata.
	Models []Model
	// List fetches the provider's live model list; nil when the provider
	// serves none. It may use the network and sends no credentials.
	List func(ctx context.Context, base, version string) ([]llm.ModelInfo, error)
	// Lookup describes a model the built-in catalog lacks through List;
	// the caller binds it to a base it resolved and a list it caches.
	Lookup func(base, id string) (Model, bool)
	// CompactPercent is the share of the window a built-in model may
	// fill before compaction; zero keeps the generic 80%-of-usable
	// policy for models the catalog does not describe.
	CompactPercent int
}

// All lists the built-in providers in menu order.
func All() []Provider {
	return []Provider{
		{
			ID:      "codex",
			Label:   "Codex subscription",
			Adapter: "codex",
			Default: "gpt-6.1-sol",
			// The windows of the Codex model catalog (models_cache.json
			// of Codex 0.163.0, fetched 2026-10-21). Codex lets a
			// request's input use 95% of the window; compaction at 90%
			// stays below that, leaving the rest for the answer and the
			// size estimate's error.
			Models: []Model{
				{ID: "gpt-6.1-sol", ContextTokens: 500000},
				{ID: "gpt-6-luna", ContextTokens: 272000},
			},
			CompactPercent: 90,
			overrideFile:   "models.json",
		},
		{
			ID:      claude.Name,
			Label:   "Claude Code",
			Adapter: "claude",
			Default: claude.DefaultModel,
			// Claude Code's default, then the aliases of the latest models.
			Models: []Model{
				{ID: claude.DefaultModel},
				{ID: "opus"},
				{ID: "sonnet"},
				{ID: "fable"},
			},
		},
		{
			ID:      llm.RouterName,
			Label:   "AI Model Router",
			Adapter: "router",
			Base:    llm.RouterURL,
			BaseEnv: "EV_ROUTER_URL",
			Default: llm.RouterDefaultModel,
			Auth:    llm.RouterAuth,
			// gx's known identifiers and capabilities, without startup I/O.
			Models: routerModels(),
		},
		{
			ID:      llm.OpenRouterName,
			Label:   "OpenRouter",
			Adapter: "openrouter",
			Base:    llm.OpenRouterURL,
			BaseEnv: "EV_OPENROUTER_URL",
			Default: llm.OpenRouterDefaultModel,
			Auth:    llm.OpenRouterAuth,
			Headers: llm.OpenRouterHeaders,
			// The tool-calling models worth a menu entry, with the
			// windows and image support of OpenRouter's /models on
			// 2026-10-22. Models outside the menu come from the live list.
			Models: []Model{
				{ID: llm.OpenRouterDefaultModel, ContextTokens: 1048576, Vision: new(true)},
				{ID: "z-ai/glm-5.3", ContextTokens: 1048576, Vision: new(false)},
				{ID: "anthropic/claude-opus-5.5", ContextTokens: 1000000, Vision: new(true)},
				{ID: "anthropic/claude-sonnet-5.5", ContextTokens: 1000000, Vision: new(true)},
				{ID: "anthropic/claude-haiku-5.5", ContextTokens: 1000000, Vision: new(true)},
				{ID: "openai/gpt-6.1-sol", ContextTokens: 1050000, Vision: new(true)},
				{ID: "openai/gpt-6-luna", ContextTokens: 1050000, Vision: new(true)},
				{ID: "google/gemini-4-argon", ContextTokens: 1048576, Vision: new(true)},
				{ID: "deepseek/deepseek-v4.1-flash", ContextTokens: 1048576, Vision: new(true)},
				{ID: "moonshotai/kimi-k3", ContextTokens: 1048576, Vision: new(true)},
			},
			List: llm.OpenRouterModels,
		},
	}
}

// routerModels mirrors gx's known identifiers and capabilities, without
// startup I/O.
func routerModels() []Model {
	var out []Model
	add := func(id string, window int, vision bool) {
		out = append(out, Model{ID: id, ContextTokens: window, Vision: new(vision)})
	}
	for _, id := range []string{
		"claude-opus-5-5", "claude-sonnet-5-5", "claude-sonnet-5",
		"claude-haiku-5-5", "gpt-6.1-sol",
		"deepseek-ai/DeepSeek-V4.1-Flash", llm.RouterDefaultModel,
	} {
		add(id, 1000000, true)
	}
	add("claude-haiku-4-5", 200000, true)
	for _, id := range []string{"gpt-5.6-luna", "gpt-6-luna", "gpt-6-sol"} {
		add(id, 1050000, true)
	}
	for _, id := range []string{
		"deepseek-ai/DeepSeek-V4-Pro-0813",
		"deepseek-ai/DeepSeek-V4-Flash-0731",
		"zai-org/GLM-5.3",
	} {
		add(id, 1000000, false)
	}
	add("moonshotai/Kimi-K3", 1048576, true)
	return out
}

// ByID returns the built-in provider with the id.
func ByID(id string) (Provider, bool) {
	return find(All(), func(p Provider) bool { return p.ID == id })
}

// ByAdapter returns the built-in provider running on the adapter.
func ByAdapter(adapter string) (Provider, bool) {
	return find(All(), func(p Provider) bool { return p.Adapter == adapter })
}

func find(providers []Provider, match func(Provider) bool) (Provider, bool) {
	i := slices.IndexFunc(providers, match)
	if i < 0 {
		return Provider{}, false
	}
	return providers[i], true
}
