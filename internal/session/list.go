package session

import "github.com/cirocosta/ev/internal/nativefile"

// DirectoryListing is a bounded live directory view.
type DirectoryListing = nativefile.DirectoryListing

// FileEntry names an ordinary workspace file or directory.
type FileEntry = nativefile.FileEntry

// ListFiles permits watchers to browse without changing session state.
func (s *Session) ListFiles(path string) (DirectoryListing, error) {
	if err := s.verifyWorkspace(); err != nil {
		return DirectoryListing{}, err
	}
	s.mu.Lock()
	cwd := s.state.Session.Cwd
	s.mu.Unlock()
	return nativefile.List(cwd, path)
}
