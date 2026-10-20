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
	query := r.URL.Query()
	read := s.ReadFile
	if query.Has("skill") {
		read = func(path string) (session.File, error) { return s.ReadSkillFile(query.Get("skill"), path) }
	}
	file, err := read(query.Get("path"))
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
	save := s.SaveFile
	query := r.URL.Query()
	if query.Has("skill") {
		save = func(client string, file session.File) (session.File, error) {
			return s.SaveSkillFile(client, query.Get("skill"), file)
		}
	}
	saved, err := save(client, file)
	replyOr(w, saved, err)
}

// requireSkill prevents skill routes from falling through to workspace access.
func requireSkill(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Query().Get("skill") == "" {
			fail(
				w,
				http.StatusBadRequest,
				CodeInvalid,
				fmt.Errorf("skill is required; provide the installed skill location"),
			)
			return
		}
		next(w, r)
	}
}
