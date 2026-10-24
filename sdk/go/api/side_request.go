// Package api defines ev HTTP request and response values.
package api

// SideQuestionRequest asks from recorded context without steering the source.
type SideQuestionRequest struct {
	Question string `json:"question"`
}
