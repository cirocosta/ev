// Package api defines ev HTTP request and response values.
package api

import (
	"github.com/cirocosta/ev/sdk/go/event"
)

// ProjectRequest preserves raw override presence and the displayed target.
// Environment is intentionally excluded from persisted request identity.
type ProjectRequest struct {
	ID           string         `json:"id"`
	Alias        string         `json:"alias"`
	Base         *string        `json:"base,omitzero"`
	EndpointHash string         `json:"endpoint_hash"`
	Repository   string         `json:"repository"`
	Settings     event.Settings `json:"settings"`
}
