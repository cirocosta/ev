package server

import (
	"errors"
	"net/http"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
)

// refreshLabel regenerates the AI label, never the person's metadata. It
// answers once the label is stored, so the next listing shows it.
func (h *handler) refreshLabel(w http.ResponseWriter, r *http.Request) {
	if _, _, ok := h.target(w, r, nil); !ok {
		return
	}
	var (
		label event.Label
		err   = routine.ErrNoLabels
	)
	if h.config.Labels != nil {
		label, err = h.config.Labels.RefreshLabel(r.Context(), r.PathValue("id"))
	}
	if errors.Is(err, routine.ErrNoLabels) {
		fail(w, http.StatusServiceUnavailable, CodeUnavailable, err)
		return
	}
	if err != nil {
		fail(w, http.StatusInternalServerError, "label_failed", err)
		return
	}
	reply(w, label)
}
