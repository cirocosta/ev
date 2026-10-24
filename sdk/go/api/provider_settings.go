// Package api defines ev HTTP request and response values.
package api

// ProviderSettings is the nonsecret machine configuration and editing permissions.
type ProviderSettings struct {
	Snapshot
	CanManage      bool `json:"can_manage"`
	CanSetDefaults bool `json:"can_set_defaults"`
}

// ProviderSettingsRequest replaces the editable machine configuration.
type ProviderSettingsRequest struct {
	Revision string         `json:"revision"`
	Config   ProviderConfig `json:"config"`
}

// ProviderDefaultsRequest replaces role assignments without changing connections.
type ProviderDefaultsRequest struct {
	Revision string           `json:"revision"`
	Defaults ProviderDefaults `json:"defaults"`
}

// ProviderKeyRequest selects machine-local auth; keys are never returned.
type ProviderKeyRequest struct {
	Revision string `json:"revision"`
	Source   string `json:"source"`
	Key      string `json:"key"`
}
