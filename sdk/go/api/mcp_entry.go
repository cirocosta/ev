// Package api defines ev HTTP request and response values.
package api

// MCPEntry is redacted metadata; Server is available only to explicit inspection.
type MCPEntry struct {
	Name        string `json:"name"`
	Source      string `json:"source"`
	Transport   string `json:"transport"`
	Trust       string `json:"trust"`
	Fingerprint string `json:"fingerprint"`
	Disabled    bool   `json:"disabled"`
}
