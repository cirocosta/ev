package cli

import (
	"fmt"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
)

// codex names the provider of sessions that name none: ev's own loop
// with a Codex model.
const codex = "codex"

// runtimes returns what runs the turns of a session with settings: ev's
// own loop with a Codex model, or Claude Code. Another model API, such
// as a chat-completions connection, is one more llm.Provider for
// agent.Native here; another agent CLI is one more agent.Runtime.
func (a *app) runtimes(
	providers func(event.Settings) (llm.Provider, error),
) func(event.Settings) (agent.Runtime, error) {
	return func(settings event.Settings) (agent.Runtime, error) {
		switch settings.Provider {
		case "", codex:
			provider, err := providers(settings)
			if err != nil {
				return nil, err
			}
			return agent.Native{Provider: provider, Window: a.paths.window(settings.Model)}, nil
		case claude.Name:
			return claude.Runtime{Model: settings.Model}, nil
		}
		return nil, fmt.Errorf(
			"unknown provider %q; switch the session to %s or %s",
			settings.Provider, codex, claude.Name,
		)
	}
}

// catalog lists what clients may pick to run a session's turns, codex
// first, each with its models, the default first.
func (p paths) catalog(defaults event.Settings, routine string) []server.Provider {
	claudeModels := claude.Models
	if defaults.Provider == claude.Name {
		claudeModels = unique(append([]string{defaults.Model}, claudeModels...))
	}
	return []server.Provider{
		{Name: codex, Models: p.models(defaults, routine)},
		{Name: claude.Name, Models: claudeModels},
	}
}

// providerDefault returns the default model of provider.
func providerDefault(provider string) string {
	if provider == claude.Name {
		return claude.DefaultModel
	}
	return defaultModel
}
