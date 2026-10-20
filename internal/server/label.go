package server

import (
	"errors"
	"net/http"

	"github.com/cirocosta/ev/internal/routine"
)

// refreshLabel changes only the AI label, never the person's metadata.
func (h *handler) refreshLabel(w http.ResponseWriter, r *http.Request) {
	if _, _, ok := h.target(w, r, nil); !ok {
		return
	}
	if h.config.Labels == nil {
		fail(
			w,
			http.StatusServiceUnavailable,
			CodeUnavailable,
			errors.New("label routines are disabled; enable routines to refresh labels"),
		)
		return
	}
	label, err := h.config.Labels.RefreshLabel(r.Context(), r.PathValue("id"))
	if errors.Is(err, routine.ErrBusy) {
		fail(w, http.StatusConflict, "busy", err)
		return
	}
	if err != nil {
		fail(w, http.StatusInternalServerError, "label_failed", err)
		return
	}
	reply(w, label)
}
