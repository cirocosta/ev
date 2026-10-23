// Package api defines ev HTTP request and response values.
package api

// ConfiguredProject is a credential-free catalog target on the executing server.
type ConfiguredProject struct {
	Alias string `json:"alias"`
	ProjectDefinition
	RepositoryKey string `json:"repository_key"`
	EndpointHash  string `json:"endpoint_hash"`
}

// ProjectFrame is one bounded NDJSON frame. Result and error are terminal.
type ProjectFrame struct {
	Type    string       `json:"type"`
	Message string       `json:"message,omitzero"`
	Result  *SessionInfo `json:"result,omitzero"`
}

// ProjectCreateRequest keeps the exact raw request stable across retries.
// Initial defaults are resolved only before the first journal event.
type ProjectCreateRequest struct {
	ProjectRequest
	Env []string `json:"env,omitzero"`
}
