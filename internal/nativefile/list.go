package nativefile

// DirectoryListing is a bounded live view of a session-relative directory.
type DirectoryListing struct {
	Path      string      `json:"path"`
	Entries   []FileEntry `json:"entries"`
	Truncated bool        `json:"truncated"`
}

// FileEntry names an ordinary file or directory, never a link.
type FileEntry struct {
	Name      string `json:"name"`
	Directory bool   `json:"directory"`
	GitStatus string `json:"git_status,omitempty"`
}
