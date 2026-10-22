package cli

import (
	"cmp"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
)

// codexName names the provider of sessions that name none: ev's own loop
// with a Codex model.
const codexName = "codex"

// provider is what may run a session's turns: its name, its default
// model and the others it offers, and the runtime it builds for a
// session's settings.
type provider struct {
	name    string
	model   string
	models  []string
	runtime func(event.Settings) (agent.Runtime, error)
}

// providers lists what this server offers, codex first. Another Chat
// Completions API is one more chatAPI; another model API is one more
// entry whose runtime is agent.Native with its llm.Provider; another
// agent CLI is one more agent.Runtime.
func (a *app) providers(
	codex func(event.Settings) (llm.Provider, error),
	routine string,
) []provider {
	return []provider{
		{
			name:   codexName,
			model:  defaultModel,
			models: append(a.paths.models(), defaultModel, routine),
			runtime: func(s event.Settings) (agent.Runtime, error) {
				p, err := codex(s)
				if err != nil {
					return nil, err
				}
				window, compactAt := a.paths.contextBudget(s.Model)
				return agent.Native{Provider: p, Window: window, CompactAt: compactAt}, nil
			},
		},
		{
			name:   claude.Name,
			model:  claude.DefaultModel,
			models: claude.Models,
			runtime: func(s event.Settings) (agent.Runtime, error) {
				return claude.Runtime{Model: s.Model}, nil
			},
		},
		a.chatProvider(routerAPI()),
		a.chatProvider(a.openRouterAPI()),
	}
}

// find returns the provider named name, the first one for an empty name.
func find(offered []provider, name string) (provider, error) {
	if name == "" {
		return offered[0], nil
	}
	names := make([]string, len(offered))
	for i, p := range offered {
		if p.name == name {
			return p, nil
		}
		names[i] = p.name
	}
	return provider{}, fmt.Errorf(
		"unknown provider %q; use one of %s", name, strings.Join(names, ", "),
	)
}

// runtimes returns what runs the turns of a session with settings.
func runtimes(offered []provider) func(event.Settings) (agent.Runtime, error) {
	return func(settings event.Settings) (agent.Runtime, error) {
		p, err := find(offered, settings.Provider)
		if err != nil {
			return nil, err
		}
		return p.runtime(settings)
	}
}

// routineProviders exposes only native completions, never an external agent loop.
func routineProviders(offered []provider, name string) func(event.Settings) (llm.Provider, error) {
	return func(settings event.Settings) (llm.Provider, error) {
		p, err := find(offered, name)
		if err != nil {
			return nil, err
		}
		runtime, err := p.runtime(settings)
		if err != nil {
			return nil, err
		}
		native, ok := runtime.(agent.Native)
		if !ok {
			return nil, fmt.Errorf(
				"routines.provider %q is not a native model API; use codex, ai-model-router, or openrouter",
				name,
			)
		}
		return native.Provider, nil
	}
}

// resolve checks the default provider and fills in its default model
// when the settings name none.
func resolve(offered []provider, defaults event.Settings) (event.Settings, error) {
	p, err := find(offered, defaults.Provider)
	if err != nil {
		return defaults, fmt.Errorf("default provider (settings.json or EV_PROVIDER): %w", err)
	}
	defaults.Model = cmp.Or(defaults.Model, p.model)
	return defaults, nil
}

// catalog lists the providers clients may pick, each with its models,
// the default first: the default settings' model for their provider.
func catalog(offered []provider, defaults event.Settings) []server.Provider {
	out := make([]server.Provider, len(offered))
	for i, p := range offered {
		first := p.model
		if p.name == cmp.Or(defaults.Provider, offered[0].name) {
			first = defaults.Model
		}
		out[i] = server.Provider{Name: p.name, Models: unique(append([]string{first}, p.models...))}
	}
	return out
}
