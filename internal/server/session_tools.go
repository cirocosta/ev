package server

import (
	"net/http"

	"github.com/cirocosta/ev/internal/tool"
)

// sessionQuery deliberately does not call target/Get/Subscribe. Reads are
// finite passive projections; mail uses a dedicated non-executing writer.
// Authentication is the existing account/device boundary, not a model identity.
func (h *handler) sessionQuery(w http.ResponseWriter, r *http.Request) {
	if _, ok := clientOf(w, r); !ok {
		return
	}
	var request tool.SessionQuery
	if !decode(w, r, &request) {
		return
	}
	out, err := h.config.Sessions.QuerySession(r.Context(), request)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, out)
}
