package server

import "net/http"

func (h *handler) listFiles(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	listing, err := s.ListFiles(r.URL.Query().Get("path"))
	replyOr(w, listing, err)
}
