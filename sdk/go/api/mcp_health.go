package api

// MCPHealth contains redacted connection diagnostics.
type MCPHealth struct {
	Server string `json:"server"`
	Status string `json:"status"`
	Error  string `json:"error,omitempty"`
}
