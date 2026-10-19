package cli

import (
	"path/filepath"
	"slices"
	"sync"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type routerModel struct {
	ID            string `json:"id"`
	ContextTokens int    `json:"context_tokens"`
	Vision        *bool  `json:"vision"`
}

// routerCatalog mirrors gx's known identifiers and capabilities, without startup I/O.
func routerCatalog() []routerModel {
	var out []routerModel
	add := func(id string, window int, vision bool) { out = append(out, routerModel{id, window, &vision}) }
	for _, id := range []string{"claude-opus-5-5", "claude-sonnet-5-5", "claude-sonnet-5", "claude-haiku-5-5", "gpt-6.1-sol", "deepseek-ai/DeepSeek-V4.1-Flash", llm.RouterDefaultModel} {
		add(id, 1000000, true)
	}
	add("claude-haiku-4-5", 200000, true)
	for _, id := range []string{"gpt-5.6-luna", "gpt-6-luna", "gpt-6-sol"} {
		add(id, 1050000, true)
	}
	for _, id := range []string{"deepseek-ai/DeepSeek-V4-Pro-0813", "deepseek-ai/DeepSeek-V4-Flash-0731", "zai-org/GLM-5.3"} {
		add(id, 1000000, false)
	}
	add("moonshotai/Kimi-K3", 1048576, true)
	return out
}

func (p paths) routerModels() []routerModel {
	models := routerCatalog()
	var local []routerModel
	readJSON(filepath.Join(p.ConfigDir, "models-ai-model-router.json"), &local)
	for _, m := range local {
		if m.ID == "" {
			continue
		}
		i := slices.IndexFunc(models, func(known routerModel) bool { return known.ID == m.ID })
		if i < 0 {
			models = append(models, m)
			continue
		}
		if m.ContextTokens > 0 {
			models[i].ContextTokens = m.ContextTokens
		}
		if m.Vision != nil {
			models[i].Vision = m.Vision
		}
	}
	return models
}

func routerCapabilities(models []routerModel, id string) (int, *bool) {
	for _, m := range models {
		if m.ID == id {
			window := m.ContextTokens
			if window <= 0 {
				window = 128000
			}
			return window, m.Vision
		}
	}
	return 128000, nil
}

func (a *app) routerProvider() provider {
	models := a.paths.routerModels()
	var mu sync.Mutex
	cache := make(map[string]agent.Native)
	ids := make([]string, 0, len(models))
	for _, m := range models {
		ids = append(ids, m.ID)
	}
	return provider{
		name:   llm.RouterName,
		model:  llm.RouterDefaultModel,
		models: ids,
		runtime: func(s event.Settings) (agent.Runtime, error) {
			override := ""
			if a.io.Getenv != nil {
				override = a.io.Getenv("EV_ROUTER_URL")
			}
			endpoint, err := llm.RouterEndpoint(override)
			if err != nil {
				return nil, err
			}
			mu.Lock()
			defer mu.Unlock()
			if runtime, ok := cache[s.Model]; ok {
				return runtime, nil
			}
			window, vision := routerCapabilities(models, s.Model)
			p, err := llm.NewChat(
				llm.ChatConfig{
					Model:   s.Model,
					URL:     endpoint,
					Key:     func() (string, error) { return llm.RouterKey(a.paths.ConfigDir, a.io.Getenv) },
					Version: a.version,
					Vision:  vision,
				},
			)
			if err != nil {
				return nil, err
			}
			runtime := agent.Native{Provider: p, Window: window}
			cache[s.Model] = runtime
			return runtime, nil
		},
	}
}
