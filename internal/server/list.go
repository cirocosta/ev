package server

import "net/http"

// listFiles answers git=defer without git status, for a client that then
// asks listFileStatus; older clients get the status inline.
func (h *handler) listFiles(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	query := r.URL.Query()
	listing, err := s.ListFiles(query.Get("path"), query.Get("git") == "defer")
	replyOr(w, listing, err)
}

func (h *handler) listFileStatus(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	status, err := s.FileStatus(r.URL.Query().Get("path"))
	replyOr(w, status, err)
}
