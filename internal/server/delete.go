package server

import (
	"errors"
	"net/http"

	"github.com/cirocosta/ev/internal/project"
)

// DeleteRequest permanently removes archived history and optionally its workspace.
type DeleteRequest struct {
	Workspace bool `json:"workspace"`
	Force     bool `json:"force"`
}

func (h *handler) delete(w http.ResponseWriter, r *http.Request) {
	var request DeleteRequest
	if !decode(w, r, &request) {
		return
	}
	err := h.config.Sessions.Delete(
		r.Context(),
		r.PathValue("id"),
		request.Workspace,
		request.Force,
	)
	if errors.Is(err, project.ErrWorkspaceDirty) {
		fail(w, http.StatusConflict, "workspace_dirty", err)
		return
	}
	done(w, err)
}
