package server

import (
	"errors"
	"net/http"
	"os"

	"github.com/cirocosta/ev/sdk/go/api"
)

// ForkRequest copies history through a recorded message into ID. Reuse ID
// and Seq when retrying a request whose response did not arrive.
type ForkRequest = api.ForkRequest

func (h *handler) fork(w http.ResponseWriter, r *http.Request) {
	if _, ok := clientOf(w, r); !ok {
		return
	}
	var request ForkRequest
	if !decode(w, r, &request) {
		return
	}
	// loading the source here would recover its unfinished turn.
	s, err := h.config.Sessions.Fork(r.Context(), r.PathValue("id"), request.ID, request.Seq)
	if errors.Is(err, os.ErrNotExist) {
		fail(w, http.StatusNotFound, CodeNotFound, err)
		return
	}
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, s.Info())
}
