// Package server exposes sessions over HTTP: JSON requests change a
// session, and a stream of newline-delimited JSON delivers its log.
package server

import (
	"cmp"
	"context"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync/atomic"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/notify"
	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/tailnet"
)

// API is the version of this HTTP API. Clients refuse a server with
// another one.
const API = 7

// HeaderClient names the client that makes a request.
const HeaderClient = "X-Ev-Client"

const (
	maxBody       = 2 << 20
	keepAlive     = 15 * time.Second
	writeDeadline = 30 * time.Second
)

// Config configures a handler.
type Config struct {
	// SSHBundleID identifies the immutable local worker payload.
	SSHBundleID   string
	sshOnboarding *sshOnboarding
	// Workers returns host-local SSH discovery; never used for peer routing or memory sync.
	Workers         func() []Machine
	MCPDir          string
	MCPGetenv       func(string) string
	Sessions        *session.Manager
	ProjectSettings string
	// Defaults are the settings of a session that requests none.
	Defaults         event.Settings
	ProviderSettings *providerconfig.Store
	CurrentDefaults  func() (event.Settings, error)
	CurrentProviders func() ([]Provider, error)
	CurrentAudits    func() bool
	// Dir is the working directory of a session that requests none.
	Dir string
	// Build identifies the server binary.
	Build string
	// Name is the machine's tailnet name, empty without Tailscale. Run
	// learns it once the tailnet listener starts, after the handlers exist.
	Name    string
	learned *atomic.Pointer[string]
	// Tailnet, when set, makes the server reachable on this machine's
	// Tailscale address by the devices of its owner, and lets local
	// clients discover the other machines.
	Tailnet Tailnet
	// Shutdown stops the server; only trusted clients may call it.
	Shutdown func()
	// Results holds what routines wrote, such as session labels; nil
	// when routines are off.
	Results *routine.Store
	// Labels refreshes AI labels through the background scheduler; nil disables refresh.
	Labels *routine.Scheduler
	// Providers are what may run a session's turns, each with the models
	// a client may pick, its default first. Historical empty provider names
	// mean Codex, independently of catalog order.
	Providers []Provider
	// Memory keeps the machine and project facts; nil when memory is off.
	Memory *memory.Store
	// Notifications keeps what needs the user; nil serves none.
	Notifications *notify.Center
	// Audits says that the jev routine audits finished turns, so that a
	// listing says Jev is checking a turn that waits for its verdict.
	Audits bool
	// Routines keeps and runs the user's routines; nil serves none.
	Routines *RoutinesConfig
	// Voice runs spoken conversations with sessions; nil serves none.
	Voice Voice
}

// Info describes a server.
type Info struct {
	ServiceProviders []providerconfig.ProviderInfo `json:"service_providers,omitempty"`
	ServiceDefaults  *providerconfig.Defaults      `json:"service_defaults,omitempty"`
	Defaults         event.Settings                `json:"defaults"`
	Capabilities     []string                      `json:"capabilities,omitzero"`
	API              int                           `json:"api"`
	Build            string                        `json:"build"`
	Name             string                        `json:"name,omitzero"`
	Host             *Host                         `json:"host,omitzero"`
}

// CreateRequest starts a session.
type CreateRequest struct {
	ID          string   `json:"id"`
	Cwd         string   `json:"cwd,omitzero"`
	General     bool     `json:"general,omitzero"`
	Env         []string `json:"env,omitzero"`
	Provider    string   `json:"provider,omitzero"`
	Model       string   `json:"model,omitzero"`
	Effort      string   `json:"effort,omitzero"`
	Permissions string   `json:"permissions,omitzero"`
	// Parent links a subagent's session to the session that started it.
	Parent *event.Parent `json:"parent,omitzero"`
}

// ActivityReply is what the sessions of a server did after Since.
type ActivityReply struct {
	Now      time.Time          `json:"now"`
	Since    time.Time          `json:"since"`
	Sessions []session.Activity `json:"sessions"`
}

// activityWindow is how far back an activity request without since looks.
const activityWindow = time.Hour

// Changes answers GET /v1/sessions/{id}/changes: each file the session
// changed, from before its first change to now.
type Changes struct {
	Files []event.FileChange `json:"files"`
}

// Models answers GET /v1/models.
type Models struct {
	// Models are those of the first provider, for clients that predate
	// providers.
	Models  []string `json:"models"`
	Efforts []string `json:"efforts"`
	// Providers are what may run a session's turns. Historical empty names
	// mean Codex.
	Providers []Provider `json:"providers,omitzero"`
}

// Provider is a choice of what runs a session's turns, such as codex
// (ev's own loop with a Codex model) or claude (Claude Code), with the
// models it offers, its default first.
type Provider struct {
	Name   string   `json:"name"`
	Models []string `json:"models"`
}

// Select returns s switched to provider and model; an empty one keeps
// its value. A new provider must be one of m's, unless m lists none, and
// brings its default model unless model names one.
func (m Models) Select(s event.Settings, provider, model string) (event.Settings, error) {
	if len(m.Providers) == 0 {
		s.Provider, s.Model = cmp.Or(provider, s.Provider), cmp.Or(model, s.Model)
		return s, nil
	}
	if provider != "" && (!m.runs(s, provider) || s.Model == "") {
		models, err := m.listed(provider)
		if err != nil {
			return s, err
		}
		s.Provider = provider
		s.Model = ""
		if len(models) > 0 {
			s.Model = models[0]
		}
	}
	s.Model = cmp.Or(model, s.Model)
	if provider != "" && s.Model == "" {
		return s, fmt.Errorf(
			"provider %q has no default model; specify a model in Settings > Defaults or in the request",
			provider,
		)
	}
	return s, nil
}

// runs keeps the historical empty provider bound to Codex, even after its
// connection is removed or the catalog is reordered.
func (m Models) runs(s event.Settings, provider string) bool {
	if provider != cmp.Or(s.Provider, "codex") {
		return false
	}
	_, err := m.listed(provider)
	return err == nil
}

// listed returns the models of provider, which must be one of m's unless
// m lists none.
func (m Models) listed(provider string) ([]string, error) {
	if len(m.Providers) == 0 {
		return nil, nil
	}
	for _, p := range m.Providers {
		if p.Name == provider {
			return p.Models, nil
		}
	}
	names := make([]string, len(m.Providers))
	for i, p := range m.Providers {
		names[i] = p.Name
	}
	return nil, fmt.Errorf(
		"unknown provider %q; use one of %s",
		provider,
		strings.Join(names, ", "),
	)
}

// Of returns the models of provider (Codex for a historical empty name),
// or Models when m lists no providers.
func (m Models) Of(provider string) []string {
	if len(m.Providers) == 0 {
		return m.Models
	}
	provider = cmp.Or(provider, "codex")
	for _, p := range m.Providers {
		if p.Name == provider {
			return p.Models
		}
	}
	return nil
}

// Efforts are the reasoning efforts a session may use.
var Efforts = []string{"minimal", "low", "medium", "high"}

// DiscardRequest removes a pending input.
type DiscardRequest struct {
	Input string `json:"input"`
}

// InterruptRequest interrupts a turn.
type InterruptRequest struct {
	Turn string `json:"turn"`
}

// ErrorBody is the body of a failed request.
type ErrorBody struct {
	Error string `json:"error"`
	Code  string `json:"code"`
}

// Error codes.
const (
	CodeConflict      = "conflict"
	CodeInvalid       = "invalid"
	CodeNotFound      = "not_found"
	CodeNotController = "not_controller"
	CodeClosed        = "closed"
	CodeCursor        = "cursor"
	CodeUnauthorized  = "unauthorized"
	CodeForbidden     = "forbidden"
	// CodeUnavailable refuses a create that may succeed when tried again.
	CodeUnavailable = "unavailable"
)

// Handler serves the API. trusted handlers, such as the one on the local
// socket, skip authentication and may stop the server and pass the
// client's environment to its sessions; others require token and gzip
// large answers for clients that accept it.
func Handler(config Config, trusted bool, token string) http.Handler {
	if trusted {
		return routes(config, true)
	}
	return gzipped(authenticate(routes(config, false), token, nil))
}

// routes serves the API without authentication; trusted routes may stop
// the server and pass the client's environment to its sessions.
func routes(config Config, trusted bool) http.Handler {
	h := &handler{
		config:    config,
		trusted:   trusted,
		repos:     newRepos(),
		reports:   &machineCache{},
		checkouts: &checkoutCache{},
		listing:   &listing{},
	}
	// only trusted clients list machines.
	if config.Tailnet != nil && trusted {
		h.discovery = newDiscovery(config.Tailnet)
		if center := config.Notifications; center != nil {
			h.discovery.found = func(machines []Machine) { center.Machines(servers(machines)) }
		}
	}
	mux := http.NewServeMux()
	mux.HandleFunc("GET /v1/ssh/aliases", h.sshAliases)
	mux.HandleFunc("POST /v1/ssh/operations", h.sshOperations)
	mux.HandleFunc("GET /v1/ssh/operations/{id}", h.sshOperations)
	mux.HandleFunc("DELETE /v1/ssh/operations/{id}", h.sshOperations)
	mux.HandleFunc("GET /v1/info", h.info)
	mux.HandleFunc("GET /v1/machine", h.report)
	mux.HandleFunc("GET /v1/projects", h.projects)
	mux.HandleFunc("GET /v1/projects/{alias}", h.project)
	mux.HandleFunc("PUT /v1/projects/{alias}", h.mutateProject)
	mux.HandleFunc("DELETE /v1/projects/{alias}", h.mutateProject)
	mux.HandleFunc("POST /v1/project-sessions", h.createProject)
	mux.HandleFunc("POST /v1/sessions", h.create)
	mux.HandleFunc("POST /v1/sessions/{id}/fork", h.fork)
	mux.HandleFunc("POST /v1/sessions/{id}/aside", h.aside)
	mux.HandleFunc("POST /v1/sessions/{id}/aside-close", h.closeAside)
	mux.HandleFunc("POST /v1/sessions/{id}/side-question", h.sideQuestion)
	mux.HandleFunc("GET /v1/sessions", h.list)
	mux.HandleFunc("POST /v1/session-query", h.sessionQuery)
	mux.HandleFunc("GET /v1/sessions/{id}/events", h.events)
	mux.HandleFunc("GET /v1/sessions/{id}/changes", h.changes)
	mux.HandleFunc("GET /v1/sessions/{id}/image", h.image)
	mux.HandleFunc("GET /v1/sessions/{id}/skill/image", h.skillImage)
	mux.HandleFunc("GET /v1/sessions/{id}/file", h.readFile)
	mux.HandleFunc("GET /v1/sessions/{id}/files", h.listFiles)
	mux.HandleFunc("GET /v1/sessions/{id}/files/status", h.listFileStatus)
	mux.HandleFunc("GET /v1/sessions/{id}/files/all", h.listAllFiles)
	mux.HandleFunc("POST /v1/sessions/{id}/file", h.saveFile)
	mux.HandleFunc("GET /v1/sessions/{id}/skill/file", h.readSkillFile)
	mux.HandleFunc("POST /v1/sessions/{id}/skill/file", h.saveSkillFile)
	mux.HandleFunc("GET /v1/sessions/{id}/skill/files", h.listSkillFiles)
	mux.HandleFunc("GET /v1/sessions/{id}/skill/files/status", h.listSkillFileStatus)
	mux.HandleFunc("POST /v1/sessions/{id}/input", h.input)
	mux.HandleFunc("POST /v1/sessions/{id}/blobs", h.upload)
	mux.HandleFunc("GET /v1/sessions/{id}/blobs/{ref}", h.download)
	mux.HandleFunc("POST /v1/sessions/{id}/interrupt", h.interrupt)
	mux.HandleFunc("POST /v1/sessions/{id}/discard", h.discard)
	mux.HandleFunc("POST /v1/sessions/{id}/decide", h.decide)
	mux.HandleFunc("POST /v1/sessions/{id}/answer", h.answer)
	mux.HandleFunc("POST /v1/sessions/{id}/claim", h.claim)
	mux.HandleFunc("POST /v1/sessions/{id}/settings", h.configure)
	mux.HandleFunc("POST /v1/sessions/{id}/goal", h.goal)
	mux.HandleFunc("POST /v1/sessions/{id}/planning", h.planning)
	mux.HandleFunc("POST /v1/sessions/{id}/meta", h.meta)
	mux.HandleFunc("POST /v1/sessions/{id}/label", h.refreshLabel)
	mux.HandleFunc("POST /v1/sessions/{id}/voice", h.voice)
	mux.HandleFunc("GET /v1/models", h.models)
	h.providerRoutes(mux)
	mux.HandleFunc("POST /v1/sessions/{id}/close", h.close)
	mux.HandleFunc("POST /v1/sessions/{id}/delete", h.delete)
	mux.HandleFunc("POST /v1/shutdown", h.shutdown)
	mux.HandleFunc("GET /v1/machines", h.machines)
	mux.HandleFunc("GET /v1/activity", h.activity)
	h.memoryRoutes(mux)
	h.mcpRoutes(mux)
	mux.HandleFunc("GET /v1/sessions/{id}/verdicts", h.verdicts)
	mux.HandleFunc("GET /v1/notifications", h.notifications)
	mux.HandleFunc("GET /v1/notifications/events", h.notificationEvents)
	mux.HandleFunc("POST /v1/notifications/read", h.readNotifications)
	mux.HandleFunc("POST /v1/notifications/dismiss", h.dismissNotification)
	mux.HandleFunc("POST /v1/notifications/act", h.act)
	mux.HandleFunc("GET /v1/routines", h.listRoutines)
	mux.HandleFunc("POST /v1/routines", h.putRoutine)
	mux.HandleFunc("POST /v1/routines/delete", h.deleteRoutine)
	mux.HandleFunc("POST /v1/routines/run", h.runRoutine)
	mux.HandleFunc("POST /v1/routines/preview", h.previewRoutine)
	mux.HandleFunc("GET /v1/voice", h.voiceState)
	mux.HandleFunc("POST /v1/voice", h.voiceControl)
	mux.HandleFunc("GET /v1/voice/events", h.voiceEvents)
	return mux
}

// authenticate requires the bearer token and rejects browsers, which
// could otherwise be used to reach the server from a web page. Without
// the token, admit, when set, may still let a request in.
func authenticate(next http.Handler, token string, admit func(*http.Request) error) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("Origin") != "" {
			fail(w, http.StatusForbidden, CodeForbidden, errors.New("browser requests are refused"))
			return
		}
		if !hasToken(r, token) {
			err := errors.New("missing or wrong token")
			if admit != nil {
				err = admit(r)
			}
			if err != nil {
				fail(w, http.StatusUnauthorized, CodeUnauthorized, err)
				return
			}
		}
		next.ServeHTTP(w, r)
	})
}

// hasToken reports whether r carries token, which must not be empty.
func hasToken(r *http.Request, token string) bool {
	given := []byte(r.Header.Get("Authorization"))
	return token != "" && subtle.ConstantTimeCompare(given, []byte("Bearer "+token)) == 1
}

type handler struct {
	config  Config
	trusted bool
	// discovery remembers peers and recent results, for /v1/machines.
	discovery *discovery
	// repos remembers the origin remote of session directories.
	repos *repos
	// reports reuses the last report of /v1/machine for a moment.
	reports *machineCache
	// checkouts reuses the last scan of the server's directory.
	checkouts *checkoutCache
	// listing reuses the last answer of GET /v1/sessions.
	listing *listing
}

func (h *handler) serverName() string {
	name := h.config.Name
	if h.config.learned != nil {
		if learned := h.config.learned.Load(); learned != nil {
			name = *learned
		}
	}
	return name
}

func (h *handler) info(w http.ResponseWriter, _ *http.Request) {
	defaults, err := h.currentDefaults()
	if err != nil {
		providerUnavailable(w)
		return
	}
	snapshot, err := h.providerSnapshot()
	if err != nil {
		providerUnavailable(w)
		return
	}
	name := h.serverName()
	capabilities := []string{
		"session-archive",
		"archive-review",
		"session-delete",
		"session-fork",
		"recorded-asides",
		"side-questions",
		"workspace-files",
		"mcp",
		"general-sessions",
		"session-tools",
	}
	if h.config.Sessions.SupportsGoals() {
		capabilities = append(capabilities, "goals")
	}
	if h.config.Labels != nil {
		capabilities = append(capabilities, "label-refresh")
	}
	if h.config.ProjectSettings != "" {
		capabilities = append(capabilities, "projects", "project-management")
	}
	if h.config.ProviderSettings != nil {
		capabilities = append(capabilities, "provider-settings")
	}
	var serviceDefaults *providerconfig.Defaults
	if h.config.ProviderSettings != nil {
		serviceDefaults = &snapshot.Effective
	}
	reply(
		w,
		Info{
			ServiceProviders: snapshot.Providers, ServiceDefaults: serviceDefaults,
			API:          API,
			Build:        h.config.Build,
			Name:         name,
			Host:         h.host(),
			Capabilities: capabilities,
			Defaults:     defaults,
		},
	)
}

// host reports the machine and its loaded sessions; it never opens logs.
func (h *handler) host() *Host {
	var infos []session.Info
	if h.config.Sessions != nil {
		infos = h.config.Sessions.Loaded()
	}
	host := newHost(h.config.Dir, readMachine(), infos)
	host.Checkouts = h.checkouts.get(h.config.Dir)
	return host
}

// report describes the shells and projects of this server; it runs ps
// and git, so unlike info it is asked for only when a client shows it.
func (h *handler) report(w http.ResponseWriter, r *http.Request) {
	report, err := h.reports.get(r.Context(), h.config.Sessions)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, report)
}

func (h *handler) create(w http.ResponseWriter, r *http.Request) {
	var request CreateRequest
	if !decode(w, r, &request) {
		return
	}
	settings, ok := h.selectSettings(w, request.Provider, request.Model)
	if !ok {
		return
	}

	settings.Effort = cmp.Or(request.Effort, settings.Effort)
	settings.Permissions = cmp.Or(request.Permissions, settings.Permissions)
	if !event.ValidPermissions(settings.Permissions) {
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
	s, err := h.createSession(request, env, settings)
	if err != nil {
		status, code := classify(err)
		if code == CodeInvalid && !errors.Is(err, session.ErrInvalid) {
			// the request did not cause it: a disk or git error may clear,
			// so a subagent runner tries again.
			status, code = http.StatusServiceUnavailable, CodeUnavailable
		}
		fail(w, status, code, err)
		return
	}
	reply(w, s.Info())
}

func (h *handler) createSession(
	request CreateRequest,
	env []string,
	settings event.Settings,
) (*session.Session, error) {
	if request.General {
		if request.Cwd != "" || request.Parent != nil {
			return nil, fmt.Errorf(
				"%w: general sessions cannot specify cwd or parent",
				session.ErrInvalid,
			)
		}
		return h.config.Sessions.CreateGeneral(request.ID, env, settings)
	}
	cwd, err := executionCwd(cmp.Or(request.Cwd, h.config.Dir))
	if err != nil {
		return nil, fmt.Errorf("%w: %v", session.ErrInvalid, err)
	}
	return h.config.Sessions.Create(request.ID, cwd, env, settings, request.Parent)
}

// executionCwd expands only the execution host's home, never request Env.
func executionCwd(cwd string) (string, error) {
	if cwd != "~" && !strings.HasPrefix(cwd, "~/") {
		return cwd, nil
	}
	home, err := os.UserHomeDir()
	if err != nil {
		return "", fmt.Errorf("resolve execution host home: %w", err)
	}
	if cwd == "~" {
		return home, nil
	}
	return filepath.Join(home, cwd[2:]), nil
}

func (h *handler) list(w http.ResponseWriter, r *http.Request) {
	answer, err := h.listing.get(h.listingKey(), time.Now(), h.listAll)
	if err != nil {
		failWith(w, err)
		return
	}
	replyTagged(w, r, answer)
}

// listAll describes every session as of now, and says when the
// description may change with time alone.
func (h *handler) listAll(now time.Time) ([]session.Info, time.Time, error) {
	infos, err := h.config.Sessions.List()
	if err != nil {
		return nil, time.Time{}, err
	}
	due := h.repos.fill(infos)
	h.labels(infos)
	return infos, earliest(due, h.audits(infos, now)), nil
}

// labels supplies legacy labels only until the root log owns an observation.
func (h *handler) labels(infos []session.Info) {
	if h.config.Results == nil {
		return
	}
	for i := range infos {
		if infos[i].Label != nil {
			continue
		}
		result, err := h.config.Results.Get(routine.LabelName, infos[i].ID)
		if err != nil || result == nil || len(result.Data) == 0 {
			continue
		}
		var label event.Label
		if json.Unmarshal(result.Data, &label) == nil {
			infos[i].Label = &label
		}
	}
}

func (h *handler) input(w http.ResponseWriter, r *http.Request) {
	var input event.Input
	if s, client, ok := h.target(w, r, &input); ok {
		done(w, s.Submit(client, input))
	}
}

// upload stores the request body, an image, as an attachment of the
// session and answers its description, which a later input names.
func (h *handler) upload(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	data, err := io.ReadAll(http.MaxBytesReader(w, r.Body, session.MaxBlob))
	if _, ok := errors.AsType[*http.MaxBytesError](err); ok {
		fail(w, http.StatusRequestEntityTooLarge, CodeInvalid, fmt.Errorf(
			"an attachment may have at most %d MB", session.MaxBlob>>20,
		))
		return
	}
	if err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, fmt.Errorf("read the attachment: %w", err))
		return
	}
	attachment, err := s.PutBlob(data)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, attachment)
}

// download answers the bytes of an attachment. They never change, so
// clients may keep them.
func (h *handler) download(w http.ResponseWriter, r *http.Request) {
	s, _, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	data, err := s.Blob(r.PathValue("ref"))
	if err != nil {
		failWith(w, err)
		return
	}
	w.Header().Set("Content-Type", http.DetectContentType(data))
	w.Header().Set("Content-Length", strconv.Itoa(len(data)))
	w.Header().Set("Cache-Control", "private, max-age=31536000, immutable")
	w.Header().Set("X-Content-Type-Options", "nosniff")
	_, _ = w.Write(data)
}

func (h *handler) changes(w http.ResponseWriter, r *http.Request) {
	if s, _, ok := h.target(w, r, nil); ok {
		reply(w, Changes{Files: s.Changes()})
	}
}

func (h *handler) discard(w http.ResponseWriter, r *http.Request) {
	var request DiscardRequest
	if s, client, ok := h.target(w, r, &request); ok {
		done(w, s.Discard(client, request.Input))
	}
}

func (h *handler) interrupt(w http.ResponseWriter, r *http.Request) {
	var request InterruptRequest
	if s, client, ok := h.target(w, r, &request); ok {
		done(w, s.Interrupt(client, request.Turn))
	}
}

func (h *handler) configure(w http.ResponseWriter, r *http.Request) {
	var change event.Change
	s, client, ok := h.target(w, r, &change)
	if !ok {
		return
	}
	if change.Provider != "" {
		// a provider change comes with a model of that provider.
		catalog, err := h.currentCatalog()
		if err != nil {
			providerUnavailable(w)
			return
		}
		settings, err := catalog.Select(event.Settings{}, change.Provider, change.Model)
		if err != nil {
			fail(w, http.StatusBadRequest, CodeInvalid, err)
			return
		}
		change.Model = settings.Model
	}
	done(w, s.Configure(client, change))
}

// meta sets the title or the description a person gave the session; it
// needs no control, since it changes no turn.
func (h *handler) meta(w http.ResponseWriter, r *http.Request) {
	var request struct {
		event.MetaChange
		IfTitle *event.Edited `json:"if_title"`
	}
	if s, client, ok := h.target(w, r, &request); ok {
		done(w, s.SetMetaIfTitle(client, request.MetaChange, request.IfTitle))
	}
}

// voice appends a voice event, such as a transcript line, for the client
// that runs the voice; it needs no control, since it changes no turn.
func (h *handler) voice(w http.ResponseWriter, r *http.Request) {
	var v event.Voice
	if s, client, ok := h.target(w, r, &v); ok {
		done(w, s.Voice(client, v))
	}
}

// goal sets, edits, pauses, resumes, or clears the session's goal.
func (h *handler) goal(w http.ResponseWriter, r *http.Request) {
	var change event.GoalChange
	if s, client, ok := h.target(w, r, &change); ok {
		done(w, s.Goal(client, change))
	}
}

// models lists the models a client may pick, and the reasoning efforts.
func (h *handler) models(w http.ResponseWriter, _ *http.Request) {
	catalog, err := h.currentCatalog()
	if err != nil {
		providerUnavailable(w)
		return
	}
	reply(w, catalog)
}

// catalog lists what a session may switch to.
func (h *handler) catalog() Models {
	models := Models{Efforts: Efforts, Providers: h.config.Providers}
	if len(models.Providers) > 0 {
		models.Models = models.Providers[0].Models
	}
	return models
}

func (h *handler) decide(w http.ResponseWriter, r *http.Request) {
	var decision event.Decision
	if s, client, ok := h.target(w, r, &decision); ok {
		done(w, s.Decide(client, decision))
	}
}

func (h *handler) answer(w http.ResponseWriter, r *http.Request) {
	var answer event.Answer
	if s, client, ok := h.target(w, r, &answer); ok {
		done(w, s.Answer(client, answer))
	}
}

func (h *handler) claim(w http.ResponseWriter, r *http.Request) {
	if s, client, ok := h.target(w, r, nil); ok {
		done(w, s.TryClaim(client))
	}
}

// CloseRequest selects archive workspace cleanup. An empty body uses safe cleanup.
type CloseRequest struct {
	Review        *event.ArchiveReview `json:"review,omitempty"`
	KeepWorkspace bool                 `json:"keep_workspace"`
	Force         bool                 `json:"force"`
}

func (h *handler) close(w http.ResponseWriter, r *http.Request) {
	client, ok := clientOf(w, r)
	if !ok {
		return
	}
	var request CloseRequest
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, maxBody))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&request); err != nil && !errors.Is(err, io.EOF) {
		fail(w, http.StatusBadRequest, CodeInvalid, err)
		return
	}
	if request.Review != nil && request.KeepWorkspace {
		fail(
			w,
			http.StatusBadRequest,
			CodeInvalid,
			errors.New("reviewed archives cannot keep the workspace"),
		)
		return
	}
	err := h.archiveRequest(r, client, request)
	if errors.Is(err, project.ErrWorkspaceDirty) {
		fail(w, http.StatusConflict, "workspace_dirty", err)
		return
	}
	done(w, err)
}

func (h *handler) archiveRequest(r *http.Request, client string, request CloseRequest) error {
	if request.Review != nil {
		return h.config.Sessions.ArchiveReviewed(
			r.Context(),
			r.PathValue("id"),
			client,
			request.Review,
			request.Force,
		)
	}
	return h.config.Sessions.Archive(
		r.Context(),
		r.PathValue("id"),
		client,
		request.KeepWorkspace,
		request.Force,
	)
}

func (h *handler) shutdown(w http.ResponseWriter, _ *http.Request) {
	if !h.trusted || h.config.Shutdown == nil {
		fail(w, http.StatusForbidden, CodeForbidden, errors.New("stop the server on its machine"))
		return
	}
	reply(w, struct{}{})
	go h.config.Shutdown()
}

// target decodes the request body into v, when v is not nil, and returns
// the session of the path and the client that asks.
func (h *handler) target(
	w http.ResponseWriter,
	r *http.Request,
	v any,
) (*session.Session, string, bool) {
	client, ok := clientOf(w, r)
	if !ok {
		return nil, "", false
	}
	if v != nil && !decode(w, r, v) {
		return nil, "", false
	}
	s, err := h.config.Sessions.Get(r.PathValue("id"))
	if err != nil {
		failWith(w, err)
		return nil, "", false
	}
	return s, client, true
}

// clientOf returns the client that asks, which every request but info
// must name.
func clientOf(w http.ResponseWriter, r *http.Request) (string, bool) {
	client := r.Header.Get(HeaderClient)
	if client == "" {
		fail(w, http.StatusBadRequest, CodeInvalid, errors.New("missing client header"))
		return "", false
	}
	return client, true
}

// activity reports the turns, tool calls, and approvals of every session
// after since: a time (RFC 3339) or a duration before now, by default an
// hour. It never loads a session.
func (h *handler) activity(w http.ResponseWriter, r *http.Request) {
	if _, ok := clientOf(w, r); !ok {
		return
	}
	now := time.Now()
	since, err := parseSince(r.URL.Query().Get("since"), now)
	if err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, err)
		return
	}
	sessions, err := h.config.Sessions.Activity(since)
	if err != nil {
		failWith(w, err)
		return
	}
	if sessions == nil {
		sessions = []session.Activity{}
	}
	reply(w, ActivityReply{Now: now, Since: since, Sessions: sessions})
}

func parseSince(value string, now time.Time) (time.Time, error) {
	if value == "" {
		return now.Add(-activityWindow), nil
	}
	if d, err := time.ParseDuration(value); err == nil && d > 0 {
		return now.Add(-d), nil
	}
	if t, err := time.Parse(time.RFC3339, value); err == nil {
		return t, nil
	}
	return time.Time{}, errors.New(
		"since must be a time such as 2026-01-02T15:04:05Z or a duration such as 1h",
	)
}

// events streams the log after the requested sequence, then a live frame,
// then new events, one JSON object per line. With claim set, the client
// takes control of the session as the stream starts.
func (h *handler) events(w http.ResponseWriter, r *http.Request) {
	s, client, ok := h.target(w, r, nil)
	if !ok {
		return
	}
	query := r.URL.Query()
	after, err := strconv.ParseUint(cmp.Or(query.Get("after"), "0"), 10, 64)
	if err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, errors.New("after must be a sequence number"))
		return
	}
	claim := ""
	if query.Get("claim") == "1" {
		claim = client
	}
	sub, err := s.Subscribe(after, claim)
	if err != nil {
		failWith(w, err)
		return
	}
	defer sub.Close()
	stream(r.Context(), newNDJSON(w), sub)
}

func stream(ctx context.Context, w *ndjson, sub *session.Subscription) {
	// the replay gathers in the buffer, which the live frame flushes.
	if sub.WriteReplay(w.buf) != nil {
		return
	}
	live := sub.Live
	if w.send(event.Event{Time: time.Now(), Type: event.TypeLive, Live: &live}) != nil {
		return
	}
	follow(ctx, w, sub.C, func() event.Event {
		return event.Event{Time: time.Now(), Type: event.TypePing}
	})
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
	replyOr(w, struct{}{}, err)
}

// replyOr answers v, or fails with err when it is not nil.
func replyOr(w http.ResponseWriter, v any, err error) {
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, v)
}

func reply(w http.ResponseWriter, v any) {
	w.Header().Set("Content-Type", "application/json")
	_ = json.NewEncoder(w).Encode(v)
}

// tagged is a JSON body with a strong ETag over it.
type tagged struct {
	body []byte
	tag  string
}

func newTagged(v any) (tagged, error) {
	body, err := json.Marshal(v)
	if err != nil {
		return tagged{}, err
	}
	body = append(body, '\n')
	sum := sha256.Sum256(body)
	return tagged{body: body, tag: `"` + hex.EncodeToString(sum[:16]) + `"`}, nil
}

// replyTagged replies with the body and its ETag, or with 304 and no
// body when the request already holds that body: a client that polls
// skips the bytes of an unchanged answer.
func replyTagged(w http.ResponseWriter, r *http.Request, t tagged) {
	w.Header().Set("ETag", t.tag)
	if holds(r.Header.Get("If-None-Match"), t.tag) {
		w.WriteHeader(http.StatusNotModified)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	_, _ = w.Write(t.body)
}

// holds reports whether an If-None-Match value names tag.
func holds(match, tag string) bool {
	for t := range strings.SplitSeq(match, ",") {
		t = strings.TrimPrefix(strings.TrimSpace(t), "W/")
		if t == tag || t == "*" {
			return true
		}
	}
	return false
}

func failWith(w http.ResponseWriter, err error) {
	status, code := classify(err)
	fail(w, status, code, err)
}

// classify is the status and code of a failed request; an error without
// a name is the request's fault.
func classify(err error) (int, string) {
	var saved *session.SavedError
	var similar *memory.Similar
	switch {
	case errors.As(err, &saved):
		return http.StatusInternalServerError, saved.Code
	case errors.Is(err, session.ErrNotFound), errors.Is(err, tailnet.ErrUnavailable),
		errors.Is(err, memory.ErrNotFound), errors.Is(err, notify.ErrNotFound),
		errors.Is(err, routine.ErrNoJob):
		return http.StatusNotFound, CodeNotFound
	case errors.As(err, &similar):
		return http.StatusConflict, CodeSimilar
	case errors.Is(err, session.ErrConflict):
		return http.StatusConflict, "conflict"
	case errors.Is(err, session.ErrBusy), errors.Is(err, session.ErrSideBusy):
		return http.StatusConflict, "busy"
	case errors.Is(err, session.ErrNotController):
		return http.StatusConflict, CodeNotController
	case errors.Is(err, session.ErrClosed):
		return http.StatusGone, CodeClosed
	case errors.Is(err, session.ErrCursor):
		return http.StatusConflict, CodeCursor
	}
	return http.StatusBadRequest, CodeInvalid
}

func fail(w http.ResponseWriter, status int, code string, err error) {
	w.Header().Set("Content-Type", "application/json")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(ErrorBody{Error: err.Error(), Code: code})
}

func (h *handler) planning(w http.ResponseWriter, r *http.Request) {
	var change event.PlanningChange
	if s, client, ok := h.target(w, r, &change); ok {
		done(w, s.SetPlanning(client, change.Enabled))
	}
}
