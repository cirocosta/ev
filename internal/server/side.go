package server

import (
	"net/http"

	"github.com/cirocosta/ev/sdk/go/api"
)

// SideQuestionRequest asks from recorded context without steering the source.
type SideQuestionRequest = api.SideQuestionRequest

func (h *handler) sideQuestion(w http.ResponseWriter, r *http.Request) {
	var request SideQuestionRequest
	s, _, ok := h.target(w, r, &request)
	if !ok {
		return
	}
	answer, err := s.SideQuestion(r.Context(), request.Question)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, answer)
}
