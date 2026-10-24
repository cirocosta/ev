// Package providerconfig owns machine-local provider selection and credentials.
package providerconfig

import "github.com/cirocosta/ev/sdk/go/api"

// Connection describes a nonsecret machine connection.
type Connection = api.ProviderConnection

// Assignment selects a connection and task options.
type Assignment = api.ProviderAssignment

// Defaults assigns each machine role.
type Defaults = api.ProviderDefaults

// Config is the editable nonsecret configuration.
type Config = api.ProviderConfig

// ProviderInfo reports local credential presence without exposing credentials.
type ProviderInfo = api.ProviderInfo

// AdapterInfo describes an available transport.
type AdapterInfo = api.AdapterInfo

// Snapshot combines persisted settings and local discovery metadata.
type Snapshot = api.ProviderSnapshot

// Adapters returns the supported adapter catalog.
func Adapters() []AdapterInfo {
	return []AdapterInfo{
		{
			ID:           "codex",
			Name:         "Codex",
			Capabilities: []string{"session", "text", "realtime", "transcription"},
			Auth:         "subscription",
			Models:       []string{},
		},
		{
			ID:           "claude",
			Name:         "Claude Code",
			Capabilities: []string{"session"},
			Auth:         "cli",
			Models:       []string{},
		},
		{
			ID:           "router",
			Name:         "Router",
			Capabilities: []string{"session", "text"},
			Auth:         "api-key",
			Models:       []string{},
		},
		{
			ID:           "openrouter",
			Name:         "OpenRouter",
			Capabilities: []string{"session", "text"},
			Auth:         "api-key",
			Models:       []string{},
		},
		{
			ID:           "chat",
			Name:         "Chat Completions",
			Capabilities: []string{"session", "text"},
			Auth:         "api-key",
			Models:       []string{},
		},
		{
			ID:           "typesafe",
			Name:         "Typesafe",
			Capabilities: []string{"completion-audit"},
			Auth:         "api-key",
			Models:       []string{},
		},
	}
}

// Supports reports whether an adapter provides a capability.
func Supports(adapter, capability string) bool {
	for _, a := range Adapters() {
		if a.ID == adapter {
			for _, c := range a.Capabilities {
				if c == capability {
					return true
				}
			}
		}
	}
	return false
}

func assignments(d *Defaults) map[string]*Assignment {
	return map[string]*Assignment{
		"work":       &d.Work,
		"background": &d.Background,
		"decisions":  &d.Decisions,
		"realtime":   &d.Realtime,
		"dictation":  &d.Dictation,
	}
}
