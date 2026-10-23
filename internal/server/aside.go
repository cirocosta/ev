package server

import (
	"net/http"

	"github.com/cirocosta/ev/sdk/go/api"
)

// AsideRequest identity includes the first question as well as the boundary.
type AsideRequest = api.AsideRequest

func (h *handler) aside(w http.ResponseWriter, r *http.Request) {
	if _, ok := clientOf(w, r); !ok {
		return
	}
	var request AsideRequest
	if !decode(w, r, &request) {
		return
	}
	s, err := h.config.Sessions.Aside(
		r.Context(),
		r.PathValue("id"),
		request.ID,
		request.Seq,
		request.Input,
	)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, s.Info())
}

func (h *handler) closeAside(w http.ResponseWriter, r *http.Request) {
	s, client, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	if err := s.CloseAside(client); err != nil {
		failWith(w, err)
		return
	}
	reply(w, s.Info())
}
