package server

import (
	"net/http"
	"strconv"
)

func (h *handler) image(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	data, err := s.Image(r.URL.Query().Get("path"))
	imageReply(w, data, err)
}

func (h *handler) skillImage(w http.ResponseWriter, r *http.Request) {
	s, _, skill, ok := h.skillTarget(w, r)
	if !ok {
		return
	}
	data, err := s.SkillImage(skill, r.URL.Query().Get("path"))
	imageReply(w, data, err)
}

func imageReply(w http.ResponseWriter, data []byte, err error) {
	if err != nil {
		failWith(w, err)
		return
	}
	w.Header().Set("Content-Type", http.DetectContentType(data))
	w.Header().Set("Content-Length", strconv.Itoa(len(data)))
	w.Header().Set("X-Content-Type-Options", "nosniff")
	w.Header().Set("Cache-Control", "no-store")
	_, _ = w.Write(data)
}
