// Package api defines ev HTTP request and response values.
package api

import (
	"cmp"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/sdk/go/event"
)

// Info describes a server.
type Info struct {
	ServiceProviders []ProviderInfo    `json:"service_providers,omitempty"`
	ServiceDefaults  *ProviderDefaults `json:"service_defaults,omitempty"`
	Defaults         event.Settings    `json:"defaults"`
	Capabilities     []string          `json:"capabilities,omitzero"`
	API              int               `json:"api"`
	Build            string            `json:"build"`
	Name             string            `json:"name,omitzero"`
	Host             *Host             `json:"host,omitzero"`
}

// CreateRequest starts a session.
type CreateRequest struct {
	ID          string   `json:"id"`
	Cwd         string   `json:"cwd,omitzero"`
	General     bool     `json:"general,omitzero"`
	Env         []string `json:"env,omitzero"`
	Provider    string   `json:"provider,omitzero"`
	Model       string   `json:"model,omitzero"`
	Effort      string   `json:"effort,omitzero"`
	Permissions string   `json:"permissions,omitzero"`
	// Parent links a subagent's session to the session that started it.
	Parent *event.Parent `json:"parent,omitzero"`
}

// Changes answers GET /v1/sessions/{id}/changes: each file the session
// changed, from before its first change to now.
type Changes struct {
	Files []event.FileChange `json:"files"`
}

// Models answers GET /v1/models.
type Models struct {
	// Models are those of the first provider, for clients that predate
	// providers.
	Models  []string `json:"models"`
	Efforts []string `json:"efforts"`
	// Providers are what may run a session's turns. Historical empty names
	// mean Codex.
	Providers []Provider `json:"providers,omitzero"`
}

// Provider is a choice of what runs a session's turns, such as codex
// (ev's own loop with a Codex model) or claude (Claude Code), with the
// models it offers, its default first.
type Provider struct {
	Name   string   `json:"name"`
	Models []string `json:"models"`
}

// Select returns s switched to provider and model; an empty one keeps
// its value. A new provider must be one of m's, unless m lists none, and
// brings its default model unless model names one.
func (m Models) Select(s event.Settings, provider, model string) (event.Settings, error) {
	if len(m.Providers) == 0 {
		s.Provider, s.Model = cmp.Or(provider, s.Provider), cmp.Or(model, s.Model)
		return s, nil
	}
	if provider != "" && (!m.runs(s, provider) || s.Model == "") {
		models, err := m.listed(provider)
		if err != nil {
			return s, err
		}
		s.Provider = provider
		s.Model = ""
		if len(models) > 0 {
			s.Model = models[0]
		}
	}
	s.Model = cmp.Or(model, s.Model)
	if provider != "" && s.Model == "" {
		return s, fmt.Errorf(
			"provider %q has no default model; specify a model in Settings > Defaults or in the request",
			provider,
		)
	}
	return s, nil
}

// runs keeps the historical empty provider bound to Codex, even after its
// connection is removed or the catalog is reordered.
func (m Models) runs(s event.Settings, provider string) bool {
	if provider != cmp.Or(s.Provider, "codex") {
		return false
	}
	_, err := m.listed(provider)
	return err == nil
}

// listed returns the models of provider, which must be one of m's unless
// m lists none.
func (m Models) listed(provider string) ([]string, error) {
	if len(m.Providers) == 0 {
		return nil, nil
	}
	for _, p := range m.Providers {
		if p.Name == provider {
			return p.Models, nil
		}
	}
	names := make([]string, len(m.Providers))
	for i, p := range m.Providers {
		names[i] = p.Name
	}
	return nil, fmt.Errorf(
		"unknown provider %q; use one of %s",
		provider,
		strings.Join(names, ", "),
	)
}

// Of returns the models of provider (Codex for a historical empty name),
// or Models when m lists no providers.
func (m Models) Of(provider string) []string {
	if len(m.Providers) == 0 {
		return m.Models
	}
	provider = cmp.Or(provider, "codex")
	for _, p := range m.Providers {
		if p.Name == provider {
			return p.Models
		}
	}
	return nil
}

// DiscardRequest removes a pending input.
type DiscardRequest struct {
	Input string `json:"input"`
}

// InterruptRequest interrupts a turn.
type InterruptRequest struct {
	Turn string `json:"turn"`
}

// ErrorBody is the body of a failed request.
type ErrorBody struct {
	Error string `json:"error"`
	Code  string `json:"code"`
}

// CloseRequest selects archive workspace cleanup. An empty body uses safe cleanup.
type CloseRequest struct {
	Review        *event.ArchiveReview `json:"review,omitempty"`
	KeepWorkspace bool                 `json:"keep_workspace"`
	Force         bool                 `json:"force"`
}
