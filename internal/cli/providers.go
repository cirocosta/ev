package cli

import (
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/providerconfig"
)

// codexName also names historical sessions whose provider is empty.
const codexName = "codex"

func (a *app) builtinConnections(routine string) []providerconfig.Connection {
	out := []providerconfig.Connection{
		{
			ID:      codexName,
			Name:    serviceLabel(codexName),
			Adapter: "codex",
			Models:  unique(append([]string{defaultModel}, append(a.paths.models(), routine)...)),
		},
		{
			ID:      claude.Name,
			Name:    serviceLabel(claude.Name),
			Adapter: "claude",
			Models:  claude.Models,
		},
	}
	for _, api := range []chatAPI{routerAPI(), a.openRouterAPI()} {
		adapter := "router"
		if api.name == llm.OpenRouterName {
			adapter = "openrouter"
		}
		ids := []string{api.model}
		for _, model := range api.models(a.paths.ConfigDir) {
			ids = append(ids, model.ID)
		}
		out = append(
			out,
			providerconfig.Connection{
				ID:      api.name,
				Name:    serviceLabel(api.name),
				Adapter: adapter,
				Models:  unique(ids),
			},
		)
	}
	return out
}
