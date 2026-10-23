// Package skill defines portable instruction metadata.
package skill

// Skill identifies instructions by their canonical file location.
type Skill struct {
	Name        string `json:"name"`
	Description string `json:"description"`
	Path        string `json:"path"`
}
