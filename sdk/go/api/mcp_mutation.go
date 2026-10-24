// Package api defines ev HTTP request and response values.
package api

// MCPMutation changes profile configuration or exact-fingerprint project trust.
type MCPMutation struct {
	File        string     `json:"file,omitempty"`
	Action      string     `json:"action"`
	Name        string     `json:"name"`
	Server      *MCPServer `json:"server,omitempty"`
	Fingerprint string     `json:"fingerprint,omitempty"`
}
