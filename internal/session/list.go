package session

import "github.com/cirocosta/ev/internal/nativefile"

// DirectoryListing is a bounded live directory view.
type DirectoryListing = nativefile.DirectoryListing

// FileEntry names an ordinary workspace file or directory.
type FileEntry = nativefile.FileEntry

// DirectoryStatus is the live git status of one directory's names.
type DirectoryStatus = nativefile.DirectoryStatus

// ListFiles permits watchers to browse without changing session state.
func (s *Session) ListFiles(path string, deferGit bool) (DirectoryListing, error) {
	cwd, err := s.browseRoot()
	if err != nil {
		return DirectoryListing{}, err
	}
	return nativefile.List(cwd, path, deferGit)
}

// AllFiles lists the workspace's files for a picker.
func (s *Session) AllFiles() (nativefile.Paths, error) {
	cwd, err := s.browseRoot()
	if err != nil {
		return nativefile.Paths{}, err
	}
	return nativefile.AllPaths(cwd)
}

// FileStatus reports the git status of a directory listed with deferGit.
func (s *Session) FileStatus(path string) (DirectoryStatus, error) {
	cwd, err := s.browseRoot()
	if err != nil {
		return DirectoryStatus{}, err
	}
	return nativefile.Status(cwd, path)
}

func (s *Session) browseRoot() (string, error) {
	if err := s.executableWorkspace(); err != nil {
		return "", err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.Session.Cwd, nil
}

// ListSkillFiles lists files beneath an exact captured skill location.
func (s *Session) ListSkillFiles(location, path string, deferGit bool) (DirectoryListing, error) {
	root, err := s.skillRoot(location)
	if err != nil {
		return DirectoryListing{}, err
	}
	return nativefile.List(root, path, deferGit)
}

// SkillFileStatus reports directory status beneath a captured skill location.
func (s *Session) SkillFileStatus(location, path string) (DirectoryStatus, error) {
	root, err := s.skillRoot(location)
	if err != nil {
		return DirectoryStatus{}, err
	}
	return nativefile.Status(root, path)
}
