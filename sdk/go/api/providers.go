// Package api defines ev HTTP request and response values.
package api

// ProviderConnection describes a nonsecret machine connection.
type ProviderConnection struct {
	ID      string   `json:"id"`
	Name    string   `json:"name"`
	Adapter string   `json:"adapter"`
	BaseURL string   `json:"base_url,omitempty"`
	Models  []string `json:"models,omitempty"`
}

// ProviderAssignment selects a connection and task options.
type ProviderAssignment struct {
	Connection string `json:"connection"`
	Model      string `json:"model,omitempty"`
	Effort     string `json:"effort,omitempty"`
	Enabled    bool   `json:"enabled"`
	Budget     int    `json:"budget,omitempty"`
	Voice      string `json:"voice,omitempty"`
}

// ProviderDefaults assigns each machine role.
type ProviderDefaults struct {
	Work       ProviderAssignment `json:"work"`
	Background ProviderAssignment `json:"background"`
	Decisions  ProviderAssignment `json:"decisions"`
	Realtime   ProviderAssignment `json:"realtime"`
	Dictation  ProviderAssignment `json:"dictation"`
}

// ProviderConfig is the editable nonsecret configuration.
type ProviderConfig struct {
	Connections []ProviderConnection `json:"connections"`
	Defaults    ProviderDefaults     `json:"defaults"`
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

// ProviderSnapshot combines persisted settings and local discovery metadata.
type ProviderSnapshot struct {
	Revision  string           `json:"revision"`
	Config    ProviderConfig   `json:"config"`
	Effective ProviderDefaults `json:"effective"`
	Providers []ProviderInfo   `json:"providers"`
	Adapters  []AdapterInfo    `json:"adapters"`
	Overrides []string         `json:"overrides,omitempty"`
}

// Snapshot preserves the embedded snapshot field name in provider responses.
type Snapshot = ProviderSnapshot
