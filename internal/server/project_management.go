package server

import (
	"encoding/json"
	"errors"
	"io"
	"net/http"

	"github.com/cirocosta/ev/internal/project"
)

type projectMutationRequest struct {
	Definition *project.Definition `json:"definition"`
	Previous   json.RawMessage     `json:"previous"`
}

func decodeProjectMutation(r *http.Request) (*project.Definition, *project.Definition, error) {
	data, err := io.ReadAll(io.LimitReader(r.Body, (64<<10)+1))
	if err != nil || len(data) > 64<<10 {
		return nil, nil, errors.New("project request must be at most 64 KiB")
	}
	request, err := projectMutationEnvelope(data, r.Method)
	if err != nil {
		return nil, nil, err
	}
	var previous *project.Definition
	if err := project.DecodeMutationJSON(request.Previous, &previous); err != nil {
		return nil, nil, errors.New("invalid previous project definition")
	}
	if r.Method == http.MethodPut && request.Definition == nil ||
		r.Method == http.MethodDelete && previous == nil {
		return nil, nil, errors.New("provide the project definition")
	}
	if err := project.ValidateMutation(
		r.PathValue("alias"),
		request.Definition,
		previous,
	); err != nil {
		return nil, nil, err
	}
	return request.Definition, previous, nil
}

func (h *handler) mutateProject(w http.ResponseWriter, r *http.Request) {
	if h.config.ProjectSettings == "" {
		http.NotFound(w, r)
		return
	}
	next, previous, err := decodeProjectMutation(r)
	if err == nil && next != nil {
		err = next.CheckLocal()
	}
	if err != nil {
		fail(w, 400, CodeInvalid, err)
		return
	}
	err = project.Mutate(
		r.Context(),
		h.config.ProjectSettings,
		r.PathValue("alias"),
		next,
		previous,
	)
	if errors.Is(err, project.ErrCatalogConflict) {
		fail(w, 409, "conflict", err)
		return
	}
	if err != nil {
		failWith(w, err)
		return
	}
	if next == nil {
		reply(w, struct {
			Removed bool `json:"removed"`
		}{true})
		return
	}
	reply(
		w,
		ConfiguredProject{
			Alias:         r.PathValue("alias"),
			Definition:    *next,
			RepositoryKey: next.Identity(),
			EndpointHash:  next.EndpointHash(),
		},
	)
}

func projectMutationEnvelope(data []byte, method string) (projectMutationRequest, error) {
	var request projectMutationRequest
	var err error
	if method == http.MethodDelete {
		var removal struct {
			Previous json.RawMessage `json:"previous"`
		}
		err = project.DecodeMutationJSON(data, &removal)
		request.Previous = removal.Previous
	} else {
		err = project.DecodeMutationJSON(data, &request)
	}
	if err != nil || len(request.Previous) == 0 {
		return request, errors.New("provide a strict project request with previous")
	}
	return request, nil
}
