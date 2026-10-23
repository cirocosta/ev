package session

import "github.com/cirocosta/ev/internal/nativefile"

// Image reads encoded raster bytes from the session workspace without control.
func (s *Session) Image(path string) ([]byte, error) {
	if err := s.executableWorkspace(); err != nil {
		return nil, err
	}
	s.mu.Lock()
	cwd := s.state.Session.Cwd
	s.mu.Unlock()
	return readImage(cwd, path)
}

// SkillImage reads beneath an exact location from the captured skill catalog.
func (s *Session) SkillImage(location, path string) ([]byte, error) {
	root, err := s.skillRoot(location)
	if err != nil {
		return nil, err
	}
	return readImage(root, path)
}

func readImage(root, path string) ([]byte, error) {
	h, err := nativefile.Open(root, path)
	if err != nil {
		return nil, err
	}
	defer h.Close()
	return h.Image()
}
