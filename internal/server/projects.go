package server

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"os"
	"time"

	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/session"
)

// ConfiguredProject is a credential-free catalog target on the executing server.
type ConfiguredProject struct {
	Alias string `json:"alias"`
	project.Definition
	RepositoryKey string `json:"repository_key"`
	EndpointHash  string `json:"endpoint_hash"`
}

// ProjectFrame is one bounded NDJSON frame. Result and error are terminal.
type ProjectFrame struct {
	Type    string        `json:"type"`
	Message string        `json:"message,omitzero"`
	Result  *session.Info `json:"result,omitzero"`
}

// ProjectCreateRequest keeps the exact raw request stable across retries.
// Settings are resolved by the client once, never overlaid on a persisted retry.
type ProjectCreateRequest struct {
	session.ProjectRequest
	Env []string `json:"env,omitzero"`
}

func (h *handler) projectCatalog() ([]ConfiguredProject, error) {
	if h.config.ProjectSettings == "" {
		return nil, errors.New("projects unsupported; upgrade the executing server")
	}
	catalog, err := project.Load(h.config.ProjectSettings)
	if err != nil {
		return nil, err
	}
	result := make([]ConfiguredProject, 0, len(catalog))
	for alias, d := range catalog {
		result = append(
			result,
			ConfiguredProject{
				Alias:         alias,
				Definition:    d,
				RepositoryKey: d.Identity(),
				EndpointHash:  d.EndpointHash(),
			},
		)
	}
	return result, nil
}

func (h *handler) projects(w http.ResponseWriter, _ *http.Request) {
	catalog, err := h.projectCatalog()
	replyOr(w, catalog, err)
}

func (h *handler) project(w http.ResponseWriter, r *http.Request) {
	catalog, err := h.projectCatalog()
	if err != nil {
		failWith(w, err)
		return
	}
	for _, p := range catalog {
		if p.Alias == r.PathValue("alias") {
			reply(w, p)
			return
		}
	}
	fail(w, http.StatusNotFound, CodeNotFound, errors.New("unknown project; check server settings"))
}

func (h *handler) createProject(w http.ResponseWriter, r *http.Request) {
	var request ProjectCreateRequest
	r.Body = http.MaxBytesReader(w, r.Body, 64<<10)
	decoder := json.NewDecoder(r.Body)
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&request); err != nil {
		fail(w, 400, CodeInvalid, errors.New("invalid project request"))
		return
	}
	if err := decoder.Decode(new(any)); err != io.EOF {
		fail(w, 400, CodeInvalid, errors.New("trailing project request data"))
		return
	}
	if !h.projectRequestSupported(w, r, request) {
		return
	}
	if p := request.Settings.Provider; p != "" {
		if _, err := h.catalog().listed(p); err != nil {
			fail(w, 400, CodeInvalid, err)
			return
		}
	}
	// the manager bounds provisioning; a client that leaves cancels it.
	ctx := r.Context()
	env := os.Environ()
	if h.trusted && len(request.Env) > 0 {
		env = request.Env
	}
	// the journal owner only sends to this buffered channel, never to the socket.
	terminal := make(chan ProjectFrame, 1)
	progress := make(chan string, 8)
	go func() {
		s, err := h.config.Sessions.CreateProject(ctx, request.ProjectRequest, env, progress)
		frame := ProjectFrame{
			Type:    "error",
			Message: "project provisioning failed; retry the identical request with the same id",
		}
		if err == nil {
			info := s.Info()
			frame = ProjectFrame{Type: "result", Result: &info}
		} else {
			frame.Message = err.Error()
		}
		terminal <- frame
	}()
	h.projectStream(ctx, w, terminal, progress)
}

func (h *handler) emptyWorkspaces() bool {
	return h.config.EmptyWorkspaces && h.config.Sessions != nil
}

func (h *handler) projectRequestSupported(
	w http.ResponseWriter,
	r *http.Request,
	request ProjectCreateRequest,
) bool {
	if !request.Empty {
		if h.config.ProjectSettings != "" {
			return true
		}
		http.NotFound(w, r)
		return false
	}
	if !h.emptyWorkspaces() {
		http.NotFound(w, r)
		return false
	}
	if request.Alias != "" || request.Repository != "" || request.EndpointHash != "" ||
		(request.Base != nil && *request.Base != "") {
		fail(
			w,
			http.StatusBadRequest,
			CodeInvalid,
			errors.New("empty workspace cannot include a Git target"),
		)
		return false
	}
	return true
}

func (h *handler) projectStream(
	ctx context.Context,
	w http.ResponseWriter,
	terminal <-chan ProjectFrame,
	progress <-chan string,
) {
	w.Header().Set("Content-Type", "application/x-ndjson")
	send := func(frame ProjectFrame) bool { return sendProjectFrame(w, frame) }
	if !send(
		ProjectFrame{
			Type:    "progress",
			Message: "resolving recorded project target and provisioning workspace",
		},
	) {
		return
	}
	ticker := time.NewTicker(5 * time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			return
		case message := <-progress:
			if !send(ProjectFrame{Type: "progress", Message: message}) {
				return
			}
		case frame := <-terminal:
			send(frame)
			return
		case <-ticker.C:
			if !send(ProjectFrame{Type: "heartbeat"}) {
				return
			}
		}
	}
}

func sendProjectFrame(w http.ResponseWriter, frame ProjectFrame) bool {
	controller := http.NewResponseController(w)
	_ = controller.SetWriteDeadline(time.Now().Add(5 * time.Second))
	data, err := json.Marshal(frame)
	if err != nil || len(data) > 256<<10 {
		data = []byte(
			`{"type":"error","message":"project response exceeds stream limit; retry the same id"}`,
		)
	}
	if _, err = w.Write(append(data, '\n')); err != nil {
		return false
	}
	return controller.Flush() == nil
}
