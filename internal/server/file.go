package server

import (
	"encoding/json"
	"errors"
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
	file, ok := decodeFile(w, r)
	if !ok {
		return
	}
	saved, err := s.SaveFile(client, file)
	replyOr(w, saved, err)
}

// skill routes are separate from the workspace ones, so that a server
// without them refuses instead of reading or saving workspace files.
func (h *handler) readSkillFile(w http.ResponseWriter, r *http.Request) {
	s, _, skill, ok := h.skillTarget(w, r)
	if !ok {
		return
	}
	file, err := s.ReadSkillFile(skill, r.URL.Query().Get("path"))
	replyOr(w, file, err)
}

func (h *handler) saveSkillFile(w http.ResponseWriter, r *http.Request) {
	s, client, skill, ok := h.skillTarget(w, r)
	if !ok {
		return
	}
	file, ok := decodeFile(w, r)
	if !ok {
		return
	}
	saved, err := s.SaveSkillFile(client, skill, file)
	replyOr(w, saved, err)
}

// skillTarget is target for a skill route, which names the skill by its
// exact catalog location.
func (h *handler) skillTarget(
	w http.ResponseWriter,
	r *http.Request,
) (*session.Session, string, string, bool) {
	skill := r.URL.Query().Get("skill")
	if skill == "" {
		fail(w, http.StatusBadRequest, CodeInvalid,
			errors.New("skill is required; provide the installed skill location"))
		return nil, "", "", false
	}
	s, client, ok := h.target(w, r, nil)
	return s, client, skill, ok
}

func decodeFile(w http.ResponseWriter, r *http.Request) (session.File, bool) {
	var file session.File
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, (6<<20)+(64<<10)))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&file); err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, fmt.Errorf("invalid file save: %w", err))
		return session.File{}, false
	}
	return file, true
}
