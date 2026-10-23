package host

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/catalog"
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

func (a *app) serviceStore() *providerconfig.Store {
	return providerconfig.New(a.paths.ConfigDir, a.paths.CodexHome, a.getenv, a.serviceSeed())
}

// serviceSeed reads legacy settings only to seed a configuration that has not
// been saved yet. environment overrides belong to the effective configuration.
func (a *app) serviceSeed() providerconfig.Config {
	legacy, jobs := a.paths.legacyServices()
	connections := a.builtinConnections(jobs.Model)
	connections = append(
		connections,
		providerconfig.Connection{
			ID:      "typesafe",
			Name:    "Typesafe",
			Adapter: "typesafe",
			Models:  []string{routine.JevModel},
		},
	)
	work := providerconfig.Assignment{
		Connection: cmp.Or(legacy.Provider, codexName),
		Model:      legacy.Model,
		Effort:     legacy.Effort,
		Enabled:    true,
	}
	if work.Model == "" {
		for _, c := range connections {
			if c.ID == work.Connection {
				work.Model = serviceModel(c)
			}
		}
	}
	return providerconfig.Config{Connections: connections, Defaults: providerconfig.Defaults{
		Work: work,
		Background: providerconfig.Assignment{
			Connection: cmp.Or(jobs.Provider, codexName),
			Model:      jobs.Model,
			Effort:     "low",
			Enabled:    !jobs.Off,
			Budget:     jobs.Budget,
		},
		Decisions: providerconfig.Assignment{
			Connection: "typesafe",
			Model:      routine.JevModel,
			Enabled:    jobs.Jev.On,
			Budget:     jobs.Jev.Budget,
		},
		Realtime: providerconfig.Assignment{
			Connection: codexName,
			Model:      realtime.DefaultModel,
			Voice:      realtime.DefaultVoice,
			Enabled:    true,
		},
		Dictation: providerconfig.Assignment{Connection: codexName, Enabled: true},
	}}
}

func (a *app) serviceDefaults(store *providerconfig.Store) (event.Settings, error) {
	config, err := store.Effective()
	if err != nil {
		return event.Settings{}, err
	}
	work := config.Defaults.Work
	connection, err := serviceConnection(config, work.Connection, "session")
	if err != nil {
		return event.Settings{}, err
	}
	return event.Settings{
		Provider:    connection.ID,
		Model:       cmp.Or(work.Model, serviceModel(connection)),
		Effort:      work.Effort,
		Permissions: event.FullAccess,
	}, nil
}

func serviceConnection(
	config providerconfig.Config,
	id, capability string,
) (providerconfig.Connection, error) {
	for _, c := range config.Connections {
		if c.ID != id {
			continue
		}
		if !providerconfig.Supports(c.Adapter, capability) {
			return c, fmt.Errorf(
				"provider %q cannot provide %s; choose a compatible provider in Settings",
				id,
				capability,
			)
		}
		return c, nil
	}
	return providerconfig.Connection{}, fmt.Errorf(
		"provider %q is no longer configured; choose a provider in Settings",
		id,
	)
}

func serviceModel(c providerconfig.Connection) string {
	if len(c.Models) > 0 {
		return c.Models[0]
	}
	if p, ok := catalog.ByAdapter(c.Adapter); ok {
		return p.Default
	}
	return ""
}

func (a *app) serviceCatalog(store *providerconfig.Store) ([]server.Provider, error) {
	config, err := store.Effective()
	if err != nil {
		return nil, err
	}
	var offered []server.Provider
	for _, c := range config.Connections {
		if !providerconfig.Supports(c.Adapter, "session") {
			continue
		}
		first := serviceModel(c)
		if c.ID == config.Defaults.Work.Connection {
			first = cmp.Or(config.Defaults.Work.Model, first)
		}
		offered = append(
			offered,
			server.Provider{Name: c.ID, Models: unique(append([]string{first}, c.Models...))},
		)
	}
	return offered, nil
}

// serviceRuntime resolves once, on the turn goroutine. a later configuration
// edit cannot move an already-created client to another endpoint or model.
func (a *app) serviceRuntime(
	store *providerconfig.Store,
	settings event.Settings,
) (agent.Runtime, error) {
	config, err := store.Effective()
	if err != nil {
		return nil, err
	}
	c, err := serviceConnection(config, cmp.Or(settings.Provider, codexName), "session")
	if err != nil {
		return nil, err
	}
	settings.Model = cmp.Or(settings.Model, serviceModel(c))
	if c.Adapter == "claude" {
		if err := serviceLoggedOut(store, c.ID); err != nil {
			return nil, err
		}
		return claude.Runtime{Model: settings.Model}, nil
	}
	return a.serviceNative(store, c, settings)
}

func serviceLoggedOut(store *providerconfig.Store, id string) error {
	snapshot, err := store.Read()
	if err != nil {
		return err
	}
	for _, p := range snapshot.Providers {
		if p.ID == id && (p.AuthSource == "logged-out" || p.AuthSource == "unavailable") {
			return fmt.Errorf("provider %q is disconnected; reconnect it in Settings", id)
		}
	}
	return nil
}

func (a *app) serviceNative(
	store *providerconfig.Store,
	c providerconfig.Connection,
	settings event.Settings,
) (agent.Native, error) {
	if c.Adapter == "codex" {
		if err := serviceLoggedOut(store, c.ID); err != nil {
			return agent.Native{}, err
		}
		p, err := llm.NewCodex(
			llm.CodexConfig{
				Model:     settings.Model,
				Effort:    settings.Effort,
				Home:      a.paths.ConfigDir,
				CodexHome: a.paths.CodexHome,
				Version:   a.version,
			},
		)
		window, compactAt := a.paths.contextBudget(settings.Model)
		return agent.Native{Provider: p, Window: window, CompactAt: compactAt}, err
	}
	return a.serviceChat(store, c, settings.Model)
}

func (a *app) serviceChat(
	store *providerconfig.Store,
	c providerconfig.Connection,
	model string,
) (agent.Native, error) {
	p, err := a.chatProvider(c)
	if err != nil {
		return agent.Native{}, err
	}
	base, err := llm.ChatBase(p.Base, p.BaseEnv, a.getenv(p.BaseEnv))
	if err != nil {
		return agent.Native{}, err
	}
	// custom instances share a wire adapter, never the built-in credential source.
	key, err := store.KeyFor(c)
	if err != nil {
		return agent.Native{}, err
	}
	window, vision, _ := p.Describe(p.Catalog(a.paths.ConfigDir), base, model)
	chat, err := llm.NewChat(
		llm.ChatConfig{
			Name:    c.ID,
			Model:   model,
			URL:     strings.TrimRight(base, "/") + "/chat/completions",
			Key:     func() (string, error) { return key, nil },
			Version: a.version,
			Vision:  vision,
			Auth:    p.Auth,
			Headers: p.Headers,
		},
	)
	return agent.Native{Provider: chat, Window: window}, err
}

// chatProvider resolves the catalog entry of a chat-completions
// connection: the built-in provider of its adapter, or a bare custom
// instance. Credentials stay with the connection.
func (a *app) chatProvider(c providerconfig.Connection) (catalog.Provider, error) {
	p, ok := catalog.ByAdapter(c.Adapter)
	switch {
	case ok:
		p.Lookup = a.lookup(p)
	case c.Adapter == "chat":
		p = catalog.Provider{ID: c.ID, Base: c.BaseURL}
	default:
		return catalog.Provider{}, fmt.Errorf("provider %q cannot generate text", c.ID)
	}
	return p, nil
}

// lookup describes models through the provider's live list, fetched
// once per base for the app's lifetime.
func (a *app) lookup(p catalog.Provider) func(base, id string) (catalog.Model, bool) {
	if p.List == nil {
		return nil
	}
	a.listOnce.Do(func() { a.lists = catalog.Lister(p.List, a.version) })
	return a.lists
}

func (a *app) backgroundProvider(store *providerconfig.Store) (llm.Provider, error) {
	c, assignment, err := store.Resolve("background")
	if err != nil {
		return nil, err
	}
	native, err := a.serviceNative(
		store,
		c,
		event.Settings{
			Provider: c.ID,
			Model:    cmp.Or(assignment.Model, serviceModel(c)),
			Effort:   assignment.Effort,
		},
	)
	return native.Provider, err
}

func servicePolicy(store *providerconfig.Store, role string) func() (bool, int) {
	return func() (bool, int) {
		_, assignment, err := store.Resolve(role)
		return err == nil, assignment.Budget
	}
}

type assignedAuditor struct {
	routine.Auditor
	connection string
}

func (a assignedAuditor) Audit(
	ctx context.Context,
	evidence routine.Evidence,
) (*event.Verdict, error) {
	verdict, err := a.Auditor.Audit(ctx, evidence)
	if verdict != nil {
		result := *verdict
		result.Provider = a.connection
		verdict = &result
	}
	return verdict, err
}

func serviceAuditor(store *providerconfig.Store) (routine.Auditor, error) {
	connection, _, err := store.Resolve("decisions")
	if err != nil {
		return nil, err
	}
	if connection.Adapter != "typesafe" {
		return nil, errors.New("select a supported completion auditor in Settings")
	}
	key, err := store.KeyFor(connection)
	if err != nil {
		return nil, err
	}
	return assignedAuditor{
		Auditor:    routine.NewJevAuditor(func() (string, error) { return key, nil }, ""),
		connection: connection.ID,
	}, nil
}

func serviceAudits(store *providerconfig.Store) bool {
	config, err := store.Effective()
	return err == nil && config.Defaults.Decisions.Enabled
}

func serviceAudio(store *providerconfig.Store, role string) (providerconfig.Assignment, error) {
	c, assignment, err := store.Resolve(role)
	if err != nil {
		return assignment, err
	}
	if c.Adapter != "codex" {
		return assignment, errors.New(
			"audio needs a Codex subscription provider; choose one in Settings",
		)
	}
	return assignment, serviceLoggedOut(store, c.ID)
}
