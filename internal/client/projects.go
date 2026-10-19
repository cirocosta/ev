package client

import (
	"bufio"
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"slices"
	"time"

	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

// Projects reads the executing server's catalog without Git effects.
func (c *Client) Projects(ctx context.Context) ([]server.ConfiguredProject, error) {
	if err := c.checkProjects(ctx); err != nil {
		return nil, err
	}
	var result []server.ConfiguredProject
	err := c.call(ctx, http.MethodGet, "/v1/projects", nil, &result)
	return result, err
}

// Project resolves an alias on this server, not the caller's machine.
func (c *Client) Project(ctx context.Context, alias string) (server.ConfiguredProject, error) {
	if err := c.checkProjects(ctx); err != nil {
		return server.ConfiguredProject{}, err
	}
	var result server.ConfiguredProject
	err := c.call(ctx, http.MethodGet, "/v1/projects/"+url.PathEscape(alias), nil, &result)
	return result, err
}

// CreateProject performs one attempt. An ambiguous transport error requires the
// identical request and ID; semantic errors must not be automatically retried.
func (c *Client) CreateProject(
	ctx context.Context,
	request server.ProjectCreateRequest,
	progress func(server.ProjectFrame),
) (session.Info, error) {
	if err := c.checkProjects(ctx); err != nil {
		return session.Info{}, err
	}
	ctx, cancel := context.WithTimeout(ctx, 10*time.Minute)
	defer cancel()
	req, err := c.request(ctx, http.MethodPost, "/v1/project-sessions", request)
	if err != nil {
		return session.Info{}, err
	}
	response, err := c.stream.Do(req)
	if err != nil {
		return session.Info{}, err
	}
	defer func() { _ = response.Body.Close() }()
	if response.StatusCode != http.StatusOK {
		data, _ := io.ReadAll(io.LimitReader(response.Body, maxResponse))
		return session.Info{}, responseError(response.StatusCode, data)
	}
	info, err := readProjectStream(response.Body, request.ID, progress)
	if err != nil {
		return session.Info{}, err
	}
	if info.Workspace.Repository != request.Repository ||
		info.Workspace.EndpointHash != request.EndpointHash {
		return session.Info{}, errors.New(
			"project result does not match pinned target; check the executing server",
		)
	}
	return info, nil
}

func readProjectStream(
	body io.ReadCloser,
	id string,
	progress func(server.ProjectFrame),
) (session.Info, error) {
	idle := time.AfterFunc(20*time.Second, func() { _ = body.Close() })
	defer idle.Stop()
	scanner := bufio.NewScanner(body)
	scanner.Buffer(make([]byte, 4096), 256<<10)
	scanner.Split(projectLine)
	for scanner.Scan() {
		idle.Reset(20 * time.Second)
		var frame server.ProjectFrame
		if err := json.Unmarshal(scanner.Bytes(), &frame); err != nil {
			return session.Info{}, fmt.Errorf("invalid project stream: %w", err)
		}
		info, terminal, err := projectOutcome(frame, id)
		if terminal || err != nil {
			return info, err
		}
		if progress != nil {
			progress(frame)
		}
	}
	return session.Info{}, fmt.Errorf(
		"ambiguous project result for %s; retry the identical request with this id: %v",
		id,
		scanner.Err(),
	)
}

func projectOutcome(frame server.ProjectFrame, id string) (session.Info, bool, error) {
	switch frame.Type {
	case "result":
		if !validProjectResult(frame.Result, id) {
			return session.Info{}, true, errors.New("invalid project result")
		}
		return *frame.Result, true, nil
	case "error":
		return session.Info{}, true, &Error{Code: server.CodeInvalid, Text: frame.Message}
	case "heartbeat", "progress":
		return session.Info{}, false, nil
	default:
		return session.Info{}, false, errors.New("unknown project stream frame")
	}
}

func projectLine(data []byte, eof bool) (int, []byte, error) {
	if i := bytes.IndexByte(data, '\n'); i >= 0 {
		return i + 1, data[:i], nil
	}
	if eof && len(data) > 0 {
		return 0, nil, io.ErrUnexpectedEOF
	}
	return 0, nil, nil
}

func (c *Client) checkProjects(ctx context.Context) error {
	info, err := c.Check(ctx)
	if err != nil {
		return err
	}
	if !slices.Contains(info.Capabilities, "projects") {
		return errors.New("executing server lacks projects support; upgrade it (no cwd fallback)")
	}
	return nil
}

// Endpoint identifies the selected transport target without authentication.
func (c *Client) Endpoint() string { return c.base }

func validProjectResult(info *session.Info, id string) bool {
	if info == nil || info.ID != id || info.Workspace == nil || info.Provisioning == nil {
		return false
	}
	return info.Provisioning.Ready && info.Workspace.ID == id && info.Cwd != "" &&
		info.Workspace.Path == info.Cwd &&
		info.Provisioning.Commit != ""
}
