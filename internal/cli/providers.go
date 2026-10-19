package cli

import (
	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

// runtimes returns what runs the turns of a session with settings: ev's
// own loop with a Codex model.
func (a *app) runtimes(
	providers func(event.Settings) (llm.Provider, error),
) func(event.Settings) (agent.Runtime, error) {
	return func(settings event.Settings) (agent.Runtime, error) {
		provider, err := providers(settings)
		if err != nil {
			return nil, err
		}
		return agent.Native{Provider: provider, Window: a.paths.window(settings.Model)}, nil
	}
}
