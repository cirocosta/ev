// Package providerconfig owns machine-local provider selection and credentials.
package providerconfig

// Connection describes a nonsecret machine connection.
type Connection struct {
	ID      string   `json:"id"`
	Name    string   `json:"name"`
	Adapter string   `json:"adapter"`
	BaseURL string   `json:"base_url,omitempty"`
	Models  []string `json:"models,omitempty"`
}

// Assignment selects a connection and task options.
type Assignment struct {
	Connection string `json:"connection"`
	Model      string `json:"model,omitempty"`
	Effort     string `json:"effort,omitempty"`
	Enabled    bool   `json:"enabled"`
	Budget     int    `json:"budget,omitempty"`
	Voice      string `json:"voice,omitempty"`
}

// Defaults assigns each machine role.
type Defaults struct {
	Work       Assignment `json:"work"`
	Background Assignment `json:"background"`
	Decisions  Assignment `json:"decisions"`
	Realtime   Assignment `json:"realtime"`
	Dictation  Assignment `json:"dictation"`
}

// Config is the editable nonsecret configuration.
type Config struct {
	Connections []Connection `json:"connections"`
	Defaults    Defaults     `json:"defaults"`
}

// ProviderInfo reports local credential presence without exposing credentials.
type ProviderInfo struct {
	ID             string   `json:"id"`
	Name           string   `json:"name"`
	Adapter        string   `json:"adapter"`
	Capabilities   []string `json:"capabilities"`
	Models         []string `json:"models"`
	AuthConfigured bool     `json:"auth_configured"`
	AuthSource     string   `json:"auth_source"`
	Problem        string   `json:"problem,omitempty"`
}

// AdapterInfo describes an available transport.
type AdapterInfo struct {
	ID           string   `json:"id"`
	Name         string   `json:"name"`
	Capabilities []string `json:"capabilities"`
	Auth         string   `json:"auth"`
	Models       []string `json:"models"`
}

// Snapshot combines persisted settings and local discovery metadata.
type Snapshot struct {
	Revision  string         `json:"revision"`
	Config    Config         `json:"config"`
	Effective Defaults       `json:"effective"`
	Providers []ProviderInfo `json:"providers"`
	Adapters  []AdapterInfo  `json:"adapters"`
	Overrides []string       `json:"overrides,omitempty"`
}

// Adapters returns the supported adapter catalog.
func Adapters() []AdapterInfo {
	return []AdapterInfo{
		{
			"codex",
			"Codex",
			[]string{"session", "text", "realtime", "transcription"},
			"subscription",
			[]string{},
		},
		{"claude", "Claude Code", []string{"session"}, "cli", []string{}},
		{"router", "Router", []string{"session", "text"}, "api-key", []string{}},
		{"openrouter", "OpenRouter", []string{"session", "text"}, "api-key", []string{}},
		{"chat", "Chat Completions", []string{"session", "text"}, "api-key", []string{}},
		{"typesafe", "Typesafe", []string{"completion-audit"}, "api-key", []string{}},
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
