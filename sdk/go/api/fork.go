// Package api defines ev HTTP request and response values.
package api

// ForkRequest copies history through a recorded message into ID. Reuse ID
// and Seq when retrying a request whose response did not arrive.
type ForkRequest struct {
	ID  string `json:"id"`
	Seq uint64 `json:"seq"`
}
