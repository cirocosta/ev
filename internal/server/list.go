package server

import (
	"net/http"

	"github.com/cirocosta/ev/internal/session"
)

// listFiles answers git=defer without git status, for a client that then
// asks listFileStatus; older clients get the status inline.
func (h *handler) listFiles(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	query := r.URL.Query()
	list := s.ListFiles
	if query.Has("skill") {
		list = func(path string, deferGit bool) (session.DirectoryListing, error) {
			return s.ListSkillFiles(query.Get("skill"), path, deferGit)
		}
	}
	listing, err := list(query.Get("path"), query.Get("git") == "defer")
	replyOr(w, listing, err)
}

func (h *handler) listFileStatus(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	query := r.URL.Query()
	statusFile := s.FileStatus
	if query.Has("skill") {
		statusFile = func(path string) (session.DirectoryStatus, error) { return s.SkillFileStatus(query.Get("skill"), path) }
	}
	status, err := statusFile(query.Get("path"))
	replyOr(w, status, err)
}
