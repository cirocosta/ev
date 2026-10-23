// Package api defines ev HTTP request and response values.
package api

import (
	"github.com/cirocosta/ev/sdk/go/event"
)

// AsideRequest identity includes the first question as well as the boundary.
type AsideRequest struct {
	ID    string      `json:"id"`
	Seq   uint64      `json:"seq"`
	Input event.Input `json:"input"`
}
