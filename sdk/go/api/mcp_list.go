// Package api defines ev HTTP request and response values.
package api

// MCPList is a redacted configuration catalog, optionally with explicit probe results.
type MCPList struct {
	Servers []MCPEntry  `json:"servers"`
	Health  []MCPHealth `json:"health,omitempty"`
	// Problem says why the project's .mcp.json adds no servers.
	Problem string `json:"problem,omitempty"`
}
