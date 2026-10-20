package nativefile

// DirectoryListing is a bounded live view of a session-relative directory.
type DirectoryListing struct {
	Path      string      `json:"path"`
	Entries   []FileEntry `json:"entries"`
	Truncated bool        `json:"truncated"`
	// GitDeferred says the entries carry no git_status: the client asks
	// for it separately (DirectoryStatus) so the listing is not held up.
	GitDeferred bool `json:"git_deferred,omitempty"`
}

// FileEntry names an ordinary file or directory, never a link.
type FileEntry struct {
	Name      string `json:"name"`
	Directory bool   `json:"directory"`
	GitStatus string `json:"git_status,omitempty"`
}

// DirectoryStatus maps the names in a session-relative directory to their
// live working-tree status; clean names are absent.
type DirectoryStatus struct {
	Path    string            `json:"path"`
	Entries map[string]string `json:"entries"`
}
