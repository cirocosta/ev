package cli

import (
	"context"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// openRouterAPI is OpenRouter. Models outside the catalog get their
// window and image support from OpenRouter's public model list.
func (a *app) openRouterAPI() chatAPI {
	a.openRouterOnce.Do(func() { a.openRouterModels = openRouterLookup(a.version) })
	return chatAPI{
		name:    llm.OpenRouterName,
		model:   llm.OpenRouterDefaultModel,
		base:    llm.OpenRouterURL,
		baseEnv: "EV_OPENROUTER_URL",
		auth:    llm.OpenRouterAuth,
		headers: llm.OpenRouterHeaders,
		known:   openRouterCatalog(),
		lookup:  a.openRouterModels,
	}
}

// openRouterCatalog is a short menu of tool-calling models, with the
// windows and image support of OpenRouter's /models on 2026-10-22.
func openRouterCatalog() []chatModel {
	var out []chatModel
	add := func(window int, vision bool, ids ...string) {
		for _, id := range ids {
			out = append(out, chatModel{id, window, &vision})
		}
	}
	add(1048576, true, llm.OpenRouterDefaultModel)
	add(1048576, false, "z-ai/glm-5.3")
	add(
		1000000,
		true,
		"anthropic/claude-opus-5.5",
		"anthropic/claude-sonnet-5.5",
		"anthropic/claude-haiku-5.5",
	)
	add(1050000, true, "openai/gpt-6.1-sol", "openai/gpt-6-luna")
	add(
		1048576,
		true,
		"google/gemini-4-argon",
		"deepseek/deepseek-v4.1-flash",
		"moonshotai/kimi-k3",
	)
	return out
}

// openRouterLookup fetches the model list once it is needed and keeps it
// after the first success; a failure leaves the defaults and retries on
// the next unknown model.
func openRouterLookup(version string) func(base, id string) (chatModel, bool) {
	var mu sync.Mutex
	lists := make(map[string][]llm.ModelInfo)
	return func(base, id string) (chatModel, bool) {
		mu.Lock()
		models, ok := lists[base]
		mu.Unlock()
		if !ok {
			ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
			defer cancel()
			fetched, err := llm.OpenRouterModels(ctx, base, version)
			if err != nil {
				return chatModel{}, false
			}
			mu.Lock()
			lists[base] = fetched
			mu.Unlock()
			models = fetched
		}
		for _, m := range models {
			if m.ID == id {
				return chatModel{
					ID:            id,
					ContextTokens: m.ContextTokens,
					Vision:        &m.Vision,
				}, true
			}
		}
		// the list answered without this model, so the defaults are a
		// real answer, not a guess.
		return chatModel{}, true
	}
}
