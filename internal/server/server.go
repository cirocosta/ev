// Package server exposes sessions over HTTP: JSON requests change a
// session, and a server-sent event stream delivers its log.
package server

import (
	"context"
	"crypto/subtle"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"strconv"
	"time"

	"github.com/cirocosta/gx/internal/event"
	"github.com/cirocosta/gx/internal/session"
)

// API is the version of this HTTP API. Clients refuse a server with
// another one.
const API = 1

const (
	maxBody       = 2 << 20
	keepAlive     = 15 * time.Second
	writeDeadline = 30 * time.Second
)

// Config configures a handler.
type Config struct {
	Sessions *session.Manager
	// Defaults are the settings of a session that requests none.
	Defaults event.Settings
	// Dir is the working directory of a session that requests none.
	Dir string
	// Build identifies the server binary.
	Build string
	// Shutdown stops the server; only trusted clients may call it.
	Shutdown func()
}

// Info describes a server.
type Info struct {
	API   int    `json:"api"`
	Build string `json:"build"`
	PID   int    `json:"pid"`
}

// CreateRequest starts a session.
type CreateRequest struct {
	ID          string   `json:"id"`
	Cwd         string   `json:"cwd,omitzero"`
	Env         []string `json:"env,omitzero"`
	Model       string   `json:"model,omitzero"`
	Effort      string   `json:"effort,omitzero"`
	Permissions string   `json:"permissions,omitzero"`
}

// InputRequest submits input.
type InputRequest struct {
	Client string      `json:"client"`
	Input  event.Input `json:"input"`
}

// InterruptRequest interrupts a turn.
type InterruptRequest struct {
	Client string `json:"client"`
	Turn   string `json:"turn"`
}

// ClaimRequest takes control of a session.
type ClaimRequest struct {
	Client string `json:"client"`
}

// DecideRequest answers an approval.
type DecideRequest struct {
	Client   string         `json:"client"`
	Decision event.Decision `json:"decision"`
}

// ErrorBody is the body of a failed request.
type ErrorBody struct {
	Error string `json:"error"`
	Code  string `json:"code"`
}

// Error codes.
const (
	CodeInvalid       = "invalid"
	CodeNotFound      = "not_found"
	CodeNotController = "not_controller"
	CodeClosed        = "closed"
	CodeUnauthorized  = "unauthorized"
	CodeForbidden     = "forbidden"
)

// Handler serves the API. trusted handlers, such as the one on the local
// socket, skip authentication and may stop the server and pass the
// client's environment to its sessions; others require token.
func Handler(config Config, trusted bool, token string) http.Handler {
	h := &handler{config: config, trusted: trusted}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /v1/info", h.info)
	mux.HandleFunc("POST /v1/sessions", h.create)
	mux.HandleFunc("GET /v1/sessions", h.list)
	mux.HandleFunc("GET /v1/sessions/{id}/events", h.events)
	mux.HandleFunc("POST /v1/sessions/{id}/input", h.input)
	mux.HandleFunc("POST /v1/sessions/{id}/interrupt", h.interrupt)
	mux.HandleFunc("POST /v1/sessions/{id}/decide", h.decide)
	mux.HandleFunc("POST /v1/sessions/{id}/claim", h.claim)
	mux.HandleFunc("POST /v1/sessions/{id}/close", h.close)
	mux.HandleFunc("POST /v1/shutdown", h.shutdown)
	if trusted {
		return mux
	}
	return authenticate(mux, token)
}

// authenticate requires the bearer token and rejects browsers, which
// could otherwise be used to reach the server from a web page.
func authenticate(next http.Handler, token string) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Origin") != "" {
			fail(w, http.StatusForbidden, CodeForbidden, errors.New("browser requests are refused"))
			return
		}
		given := []byte(r.Header.Get("Authorization"))
		want := []byte("Bearer " + token)
		if token == "" || subtle.ConstantTimeCompare(given, want) != 1 {
			fail(w, http.StatusUnauthorized, CodeUnauthorized, errors.New("missing or wrong token"))
			return
		}
		next.ServeHTTP(w, r)
	})
}

type handler struct {
	config  Config
	trusted bool
}

func (h *handler) info(w http.ResponseWriter, _ *http.Request) {
	reply(w, Info{API: API, Build: h.config.Build, PID: os.Getpid()})
}

func (h *handler) create(w http.ResponseWriter, r *http.Request) {
	var request CreateRequest
	if !decode(w, r, &request) {
		return
	}
	settings := h.config.Defaults
	settings.Model = or(request.Model, settings.Model)
	settings.Effort = or(request.Effort, settings.Effort)
	settings.Permissions = or(request.Permissions, settings.Permissions)
	if settings.Permissions != event.FullAccess && settings.Permissions != event.Ask {
		fail(
			w,
			http.StatusBadRequest,
			CodeInvalid,
			fmt.Errorf("unknown permissions %q", settings.Permissions),
		)
		return
	}
	env := os.Environ()
	if h.trusted && len(request.Env) > 0 {
		env = request.Env
	}
	s, err := h.config.Sessions.Create(request.ID, or(request.Cwd, h.config.Dir), env, settings)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, s.Info())
}

func (h *handler) list(w http.ResponseWriter, _ *http.Request) {
	infos, err := h.config.Sessions.List()
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, infos)
}

func (h *handler) input(w http.ResponseWriter, r *http.Request) {
	var request InputRequest
	if s, ok := h.target(w, r, &request); ok {
		done(w, s.Submit(request.Client, request.Input))
	}
}

func (h *handler) interrupt(w http.ResponseWriter, r *http.Request) {
	var request InterruptRequest
	if s, ok := h.target(w, r, &request); ok {
		done(w, s.Interrupt(request.Client, request.Turn))
	}
}

func (h *handler) decide(w http.ResponseWriter, r *http.Request) {
	var request DecideRequest
	if s, ok := h.target(w, r, &request); ok {
		done(w, s.Decide(request.Client, request.Decision))
	}
}

func (h *handler) claim(w http.ResponseWriter, r *http.Request) {
	var request ClaimRequest
	if s, ok := h.target(w, r, &request); ok {
		s.Claim(request.Client)
		reply(w, struct{}{})
	}
}

func (h *handler) close(w http.ResponseWriter, r *http.Request) {
	if s, ok := h.target(w, r, nil); ok {
		done(w, s.Close())
	}
}

func (h *handler) shutdown(w http.ResponseWriter, _ *http.Request) {
	if !h.trusted || h.config.Shutdown == nil {
		fail(w, http.StatusForbidden, CodeForbidden, errors.New("stop the server on its machine"))
		return
	}
	reply(w, struct{}{})
	go h.config.Shutdown()
}

// target decodes the request body into v, when v is not nil, and finds the
// session of the path.
func (h *handler) target(w http.ResponseWriter, r *http.Request, v any) (*session.Session, bool) {
	if v != nil && !decode(w, r, v) {
		return nil, false
	}
	s, err := h.config.Sessions.Get(r.PathValue("id"))
	if err != nil {
		failWith(w, err)
		return nil, false
	}
	return s, true
}

// events streams the log after the requested sequence, then a live frame,
// then new events. With claim set, the client first takes control of the
// session.
func (h *handler) events(w http.ResponseWriter, r *http.Request) {
	s, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	query := r.URL.Query()
	after, err := strconv.ParseUint(or(query.Get("after"), "0"), 10, 64)
	if err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, errors.New("after must be a sequence number"))
		return
	}
	// a claim before the subscription makes its live frame name this
	// client as the controller.
	if client := query.Get("client"); query.Get("claim") == "1" && client != "" {
		s.Claim(client)
	}
	sub := s.Subscribe(after)
	defer sub.Close()
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-store")
	stream(r.Context(), newWriter(w), sub)
}

func stream(ctx context.Context, w *sseWriter, sub *session.Subscription) {
	for _, e := range sub.Replay {
		if w.send(e) != nil {
			return
		}
	}
	live := sub.Live
	if w.send(event.Event{Time: time.Now(), Type: event.TypeLive, Live: &live}) != nil {
		return
	}
	ticker := time.NewTicker(keepAlive)
	defer ticker.Stop()
	for pump(ctx, w, sub.C, ticker.C) {
	}
}

// pump writes the next event or keep-alive and reports whether the stream
// goes on.
func pump(
	ctx context.Context,
	w *sseWriter,
	events <-chan event.Event,
	ticks <-chan time.Time,
) bool {
	select {
	case e, ok := <-events:
		return ok && w.send(e) == nil
	case <-ticks:
		return w.ping() == nil
	case <-ctx.Done():
		return false
	}
}

// sseWriter writes server-sent events, each with a write deadline so that
// a client that stops reading cannot hold the stream forever.
type sseWriter struct {
	w          io.Writer
	controller *http.ResponseController
}

func newWriter(w http.ResponseWriter) *sseWriter {
	return &sseWriter{w: w, controller: http.NewResponseController(w)}
}

func (s *sseWriter) send(e event.Event) error {
	data, err := json.Marshal(e)
	if err != nil {
		return err
	}
	if e.Seq != 0 {
		return s.write(fmt.Sprintf("id: %d\ndata: %s\n\n", e.Seq, data))
	}
	return s.write(fmt.Sprintf("data: %s\n\n", data))
}

func (s *sseWriter) ping() error {
	return s.write(": ping\n\n")
}

func (s *sseWriter) write(text string) error {
	_ = s.controller.SetWriteDeadline(time.Now().Add(writeDeadline))
	if _, err := io.WriteString(s.w, text); err != nil {
		return err
	}
	return s.controller.Flush()
}

func decode(w http.ResponseWriter, r *http.Request, v any) bool {
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, maxBody))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(v); err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, fmt.Errorf("invalid request: %w", err))
		return false
	}
	return true
}

func done(w http.ResponseWriter, err error) {
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, struct{}{})
}

func reply(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(v)
}

func failWith(w http.ResponseWriter, err error) {
	switch {
	case errors.Is(err, session.ErrNotFound):
		fail(w, http.StatusNotFound, CodeNotFound, err)
	case errors.Is(err, session.ErrNotController):
		fail(w, http.StatusConflict, CodeNotController, err)
	case errors.Is(err, session.ErrClosed):
		fail(w, http.StatusGone, CodeClosed, err)
	default:
		fail(w, http.StatusBadRequest, CodeInvalid, err)
	}
}

func fail(w http.ResponseWriter, status int, code string, err error) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(ErrorBody{Error: err.Error(), Code: code})
}

func or(value, fallback string) string {
	if value == "" {
		return fallback
	}
	return value
}
