// Package api defines ev HTTP request and response values.
package api

// ProjectDefinition keeps the Git endpoint separate from the default remote branch.
type ProjectDefinition struct {
	Repository string `json:"repository"`
	BaseBranch string `json:"base_branch"`
}
