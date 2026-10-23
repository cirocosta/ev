// Package api defines ev HTTP request and response values.
package api

import (
	"github.com/cirocosta/ev/sdk/go/message"
)

// SideAnswer is transient. Its text and usage do not belong to the main turn.
type SideAnswer struct {
	Text  string        `json:"text"`
	Usage message.Usage `json:"usage"`
}
