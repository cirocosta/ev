// Package api defines ev HTTP request and response values.
package api

import (
	"time"
)

// MCPServer is a complete launch or HTTP definition.
type MCPServer struct {
	Transport          string            `json:"transport"`
	URL                string            `json:"url,omitempty"`
	BearerEnv          string            `json:"bearer_env,omitempty"`
	Command            string            `json:"command,omitempty"`
	Args               []string          `json:"args,omitempty"`
	Env                map[string]string `json:"env,omitempty"`
	Headers            map[string]string `json:"headers,omitempty"`
	HeaderEnv          map[string]string `json:"header_env,omitempty"`
	Disabled           bool              `json:"disabled,omitempty"`
	StartupTimeoutMS   *int              `json:"startup_timeout_ms,omitempty"`
	OperationTimeoutMS *int              `json:"operation_timeout_ms,omitempty"`
	OAuth              *MCPOAuthConfig   `json:"oauth,omitempty"`
}

// StartupTimeout is the bounded connection deadline.
func (s MCPServer) StartupTimeout() time.Duration {
	return mcpTimeout(s.StartupTimeoutMS, 10*time.Second)
}

// OperationTimeout is the bounded per-call deadline.
func (s MCPServer) OperationTimeout() time.Duration {
	return mcpTimeout(s.OperationTimeoutMS, 60*time.Second)
}

func mcpTimeout(v *int, d time.Duration) time.Duration {
	if v != nil {
		return time.Duration(*v) * time.Millisecond
	}
	return d
}
