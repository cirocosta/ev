// Package api defines ev HTTP request and response values.
package api

import (
	"strings"
)

// Machine describes a tailnet device or an explicitly configured SSH worker.
// URL and Unix are mutually exclusive endpoints; both are empty when offline.
// Unix is a host-local absolute socket path, returned only to trusted clients.
type Machine struct {
	Name       string `json:"name"`
	Unix       string `json:"unix,omitzero"`
	Diagnostic string `json:"diagnostic,omitzero"`
	DNS        string `json:"dns"`
	OS         string `json:"os"`
	Online     bool   `json:"online"`
	Self       bool   `json:"self,omitzero"`
	URL        string `json:"url,omitzero"`
	Host       *Host  `json:"host,omitzero"`
	Build      string `json:"build,omitzero"`
}

// Named reports whether name is the machine's name or DNS name, ignoring
// case and a trailing dot.
func (m Machine) Named(name string) bool {
	if name == "" {
		return false
	}
	if strings.HasPrefix(strings.ToLower(m.Name), "ssh:") ||
		strings.HasPrefix(strings.ToLower(name), "ssh:") {
		return strings.EqualFold(m.Name, name)
	}
	return strings.EqualFold(m.Name, name) ||
		strings.EqualFold(strings.TrimSuffix(m.DNS, "."), strings.TrimSuffix(name, "."))
}
