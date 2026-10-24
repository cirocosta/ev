// Package client talks to an ev server: over the local socket, or over TCP
// with a token.
package client

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"time"

	"github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

const maxResponse = 16 << 20

// headerTimeout bounds the wait for a response's headers, so that an event
// stream reconnecting to a frozen server fails and retries instead of
// hanging.
var headerTimeout = 30 * time.Second

// Error is a request the server refused.
type Error struct {
	Code string
	Text string
}

func (e *Error) Error() string { return e.Text }

// IsCode reports whether the server refused a request with code.
func IsCode(err error, code string) bool {
	var e *Error
	return errors.As(err, &e) && e.Code == code
}

// Client is a connection to one server on behalf of one client id.
type Client struct {
	base  string
	token string
	id    string
	http  *http.Client
	// stream has no overall timeout, for event streams; only its headers
	// must arrive in time.
	stream *http.Client
	// side waits for a bounded model answer beyond the ordinary API deadline.
	side *http.Client
}

// Socket returns a client of the server on the local socket at path,
// acting as client id.
func Socket(path, id string) *Client {
	transport := &http.Transport{
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var dialer net.Dialer
			return dialer.DialContext(ctx, "unix", path)
		},
	}
	return newClient("http://ev", "", id, transport)
}

// Machine connects to an endpoint returned by trusted local discovery.
// Unix is deliberately not accepted by Remote's general URL parser.
func Machine(m api.Machine, id string) (*Client, error) {
	if m.Unix != "" {
		if !strings.HasPrefix(m.Name, "ssh:") || !strings.HasPrefix(m.Unix, "/") || m.URL != "" {
			return nil, errors.New("invalid SSH worker endpoint")
		}
		return Socket(m.Unix, id), nil
	}
	return Remote(m.URL, "", id)
}

// Remote returns a client of the server at rawURL that authenticates with
// token and acts as client id. It never uses a proxy or follows a
// redirect, so the token goes only to that server.
func Remote(rawURL, token, id string) (*Client, error) {
	parsed, err := url.Parse(rawURL)
	if err != nil || (parsed.Scheme != "http" && parsed.Scheme != "https") || parsed.Host == "" {
		return nil, fmt.Errorf("invalid server URL %q", rawURL)
	}
	transport := &http.Transport{Proxy: nil, ForceAttemptHTTP2: true}
	return newClient(strings.TrimSuffix(rawURL, "/"), token, id, transport), nil
}

func newClient(base, token, id string, transport *http.Transport) *Client {
	noRedirect := func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	transport.ResponseHeaderTimeout = headerTimeout
	sideTransport := transport.Clone()
	sideTransport.ResponseHeaderTimeout = 2 * time.Minute
	return &Client{
		base:  base,
		token: token,
		id:    id,
		http: &http.Client{
			Transport:     transport,
			Timeout:       30 * time.Second,
			CheckRedirect: noRedirect,
		},
		stream: &http.Client{Transport: transport, CheckRedirect: noRedirect},
		side: &http.Client{
			Transport:     sideTransport,
			Timeout:       2 * time.Minute,
			CheckRedirect: noRedirect,
		},
	}
}

// CloseIdleConnections releases idle HTTP connections in both transport pools.
// It does not interrupt active requests or streams, and the Client remains usable.
// Cancel the contexts of active operations before discarding a Client.
func (c *Client) CloseIdleConnections() {
	c.http.CloseIdleConnections()
	c.side.CloseIdleConnections()
}

// Info describes the server.
func (c *Client) Info(ctx context.Context) (api.Info, error) {
	var info api.Info
	err := c.call(ctx, http.MethodGet, "/v1/info", nil, &info)
	return info, err
}

// Check describes the server and fails when it speaks another API.
func (c *Client) Check(ctx context.Context) (api.Info, error) {
	info, err := c.Info(ctx)
	if err == nil && info.API != api.API {
		err = fmt.Errorf("the server speaks API %d, this ev speaks %d", info.API, api.API)
	}
	return info, err
}

// Create starts a session, or returns it when request.ID exists.
func (c *Client) Create(ctx context.Context, request api.CreateRequest) (api.SessionInfo, error) {
	var info api.SessionInfo
	err := c.call(ctx, http.MethodPost, "/v1/sessions", request, &info)
	return info, err
}

// List describes the server's sessions, most recent first.
func (c *Client) List(ctx context.Context) ([]api.SessionInfo, error) {
	var infos []api.SessionInfo
	err := c.call(ctx, http.MethodGet, "/v1/sessions", nil, &infos)
	return infos, err
}

// Submit sends input, retrying with the same id until the server answers.
// The server accepts an id once, so a retry cannot run input twice.
func (c *Client) Submit(ctx context.Context, id string, input event.Input) error {
	return retry(ctx, func() error {
		return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/input", input, nil)
	})
}

// Discard removes input if it is still pending, without interrupting a turn.
func (c *Client) Discard(ctx context.Context, id, input string) error {
	request := api.DiscardRequest{Input: input}
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/discard", request, nil)
}

// Interrupt interrupts turn if it still runs.
func (c *Client) Interrupt(ctx context.Context, id, turn string) error {
	request := api.InterruptRequest{Turn: turn}
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/interrupt", request, nil)
}

// Answer answers a question; only the first answer counts.
func (c *Client) Answer(ctx context.Context, id string, answer event.Answer) error {
	return retry(ctx, func() error {
		return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/answer", answer, nil)
	})
}

// Decide answers an approval; only the first answer counts.
func (c *Client) Decide(ctx context.Context, id string, decision event.Decision) error {
	return retry(ctx, func() error {
		return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/decide", decision, nil)
	})
}

// Configure switches the model or the effort from the next turn on.
func (c *Client) Configure(ctx context.Context, id string, change event.Change) error {
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/settings", change, nil)
}

// Goal sets, edits, pauses, resumes, or clears a session's goal.
func (c *Client) Goal(ctx context.Context, id string, change event.GoalChange) error {
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/goal", change, nil)
}

// SetMeta sets a session's title or description, which needs no control;
// a nil field keeps its value and an empty one clears it.
func (c *Client) SetMeta(ctx context.Context, id string, change event.MetaChange) error {
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/meta", change, nil)
}

// Voice appends a voice event to a session: the start or end of a voice
// attachment, or a transcript line. It needs no control. Events have no
// id, so a failed request is not retried.
func (c *Client) Voice(ctx context.Context, id string, v event.Voice) error {
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/voice", v, nil)
}

// Models lists the models and efforts a session may switch to.
func (c *Client) Models(ctx context.Context) (api.Models, error) {
	var models api.Models
	err := c.call(ctx, http.MethodGet, "/v1/models", nil, &models)
	return models, err
}

// Changes lists each file a session changed, from before its first
// change to now.
func (c *Client) Changes(ctx context.Context, id string) ([]event.FileChange, error) {
	var changes api.Changes
	err := c.call(ctx, http.MethodGet, "/v1/sessions/"+id+"/changes", nil, &changes)
	return changes.Files, err
}

// Claim takes control of a session.
func (c *Client) Claim(ctx context.Context, id string) error {
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/claim", nil, nil)
}

// Close archives a session and safely removes its managed workspace. It
// sends no choice, so a server without session-archive still just closes it.
func (c *Client) Close(ctx context.Context, id string) error {
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/close", nil, nil)
}

// Archive retains history. keepWorkspace preserves files; force explicitly
// acknowledges discarding local work, never a changed ownership binding.
func (c *Client) Archive(ctx context.Context, id string, keepWorkspace, force bool) error {
	if !keepWorkspace && !force {
		return c.Close(ctx, id)
	}
	info, err := c.Info(ctx)
	if err != nil {
		return err
	}
	if !slices.Contains(info.Capabilities, "session-archive") {
		return errors.New(
			"executing server lacks archive workspace cleanup; upgrade ev on that machine",
		)
	}
	request := struct {
		KeepWorkspace bool `json:"keep_workspace"`
		Force         bool `json:"force"`
	}{keepWorkspace, force}
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/close", request, nil)
}

// Machines lists the devices of the tailnet and their ev servers, as the
// local server finds them.
func (c *Client) Machines(ctx context.Context) ([]api.Machine, error) {
	var machines []api.Machine
	err := c.call(ctx, http.MethodGet, "/v1/machines", nil, &machines)
	return machines, err
}

// Shutdown stops a local server.
func (c *Client) Shutdown(ctx context.Context) error {
	return c.call(ctx, http.MethodPost, "/v1/shutdown", struct{}{}, nil)
}

func (c *Client) call(ctx context.Context, method, path string, body, out any) error {
	return c.callWith(ctx, c.http, method, path, body, out)
}

func (c *Client) callWith(
	ctx context.Context,
	client *http.Client,
	method, path string,
	body, out any,
) error {
	request, err := c.request(ctx, method, path, body)
	if err != nil {
		return err
	}
	response, err := client.Do(request)
	if err != nil {
		return err
	}
	defer func() { _ = response.Body.Close() }()
	data, err := io.ReadAll(io.LimitReader(response.Body, maxResponse))
	if err != nil {
		return err
	}
	if response.StatusCode != http.StatusOK {
		return responseError(response.StatusCode, data)
	}
	if out == nil {
		return nil
	}
	return json.Unmarshal(data, out)
}

func (c *Client) request(
	ctx context.Context,
	method, path string,
	body any,
) (*http.Request, error) {
	var reader io.Reader
	if body != nil {
		data, err := json.Marshal(body)
		if err != nil {
			return nil, err
		}
		reader = bytes.NewReader(data)
	}
	request, err := http.NewRequestWithContext(ctx, method, c.base+path, reader)
	if err != nil {
		return nil, err
	}
	if body != nil {
		request.Header.Set("Content-Type", "application/json")
	}
	if c.token != "" {
		request.Header.Set("Authorization", "Bearer "+c.token)
	}
	request.Header.Set(api.HeaderClient, c.id)
	return request, nil
}

func responseError(status int, data []byte) error {
	var body api.ErrorBody
	if json.Unmarshal(data, &body) != nil || body.Error == "" {
		body.Error = fmt.Sprintf("server answered %d", status)
	}
	return &Error{Code: body.Code, Text: body.Error}
}

// retry repeats a request that failed in transit, with a growing delay,
// until it gets an answer or ctx ends. Answers that refuse the request are
// returned at once.
func retry(ctx context.Context, request func() error) error {
	delay := 100 * time.Millisecond
	for {
		err := request()
		var refused *Error
		if err == nil || errors.As(err, &refused) || ctx.Err() != nil {
			return err
		}
		select {
		case <-time.After(delay):
		case <-ctx.Done():
			return err
		}
		delay = min(2*delay, 3*time.Second)
	}
}

// SetPlanning explicitly enables or disables planning without starting a turn.
func (c *Client) SetPlanning(ctx context.Context, id string, enabled bool) error {
	return c.call(
		ctx,
		http.MethodPost,
		"/v1/sessions/"+id+"/planning",
		event.PlanningChange{Enabled: enabled},
		nil,
	)
}

// ArchiveReviewed approves a curated record and safely removes its workspace.
func (c *Client) ArchiveReviewed(
	ctx context.Context,
	id string,
	review *event.ArchiveReview,
	force bool,
) error {
	info, err := c.Info(ctx)
	if err != nil {
		return err
	}
	if !slices.Contains(info.Capabilities, "archive-review") {
		return errors.New("executing server lacks archive review; upgrade ev on that machine")
	}
	request := api.CloseRequest{Review: review, Force: force}
	if review == nil {
		return errors.New("archive review is required")
	}
	return c.call(ctx, http.MethodPost, "/v1/sessions/"+id+"/close", request, nil)
}
