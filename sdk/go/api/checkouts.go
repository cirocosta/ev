// Package api defines ev HTTP request and response values.
package api

// Checkout is a git work tree in the server's directory, so that a
// client can start a project's session on a machine where no session of
// it ran yet.
type Checkout struct {
	Dir string `json:"dir"`
	// Repo is the normalized origin remote, as sessions report it.
	Repo string `json:"repo"`
}
