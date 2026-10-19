package server

import (
	"encoding/json"
	"fmt"
	"net/http"

	"github.com/cirocosta/ev/internal/session"
)

func (h *handler) readFile(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	file, err := s.ReadFile(r.URL.Query().Get("path"))
	replyOr(w, file, err)
}

func (h *handler) saveFile(w http.ResponseWriter, r *http.Request) {
	s, client, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	var file session.File
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, (6<<20)+(64<<10)))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&file); err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, fmt.Errorf("invalid file save: %w", err))
		return
	}
	saved, err := s.SaveFile(client, file)
	replyOr(w, saved, err)
}
