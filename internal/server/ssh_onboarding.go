package server

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"sync"
	"time"
)

type sshRequest struct {
	ID       string `json:"id"`
	Host     string `json:"host"`
	Config   string `json:"config"`
	Socket   string `json:"socket"`
	Action   string `json:"action"`
	Previous string `json:"previous"`
}
type sshOperation struct {
	ID      string `json:"id"`
	State   string `json:"state"`
	Phase   string `json:"phase"`
	Message string `json:"message"`
	Socket  string `json:"socket"`
	Host    string `json:"host"`
	Config  string `json:"config"`
	OS      string `json:"os"`
	Arch    string `json:"arch"`
}
type sshRecord struct {
	discovery sshDiscovery
	op        sshOperation
	request   sshRequest
	consumed  bool
	active    bool
	cancel    context.CancelFunc
}
type sshOnboarding struct {
	mu       sync.Mutex
	ctx      context.Context
	wg       sync.WaitGroup
	records  map[string]*sshRecord
	order    []string
	bundleID string
	closed   bool
}

func newSSHOnboarding(ctx context.Context, bundle string) *sshOnboarding {
	return &sshOnboarding{ctx: ctx, bundleID: bundle, records: map[string]*sshRecord{}}
}

// close follows cancellation and serializes with the last admitted operation.
func (s *sshOnboarding) close() {
	s.mu.Lock()
	s.closed = true
	s.mu.Unlock()
	s.wg.Wait()
}

func validateSSHRequest(r sshRequest) error {
	if !sshAlias.MatchString(r.ID) || !sshAlias.MatchString(r.Host) {
		return errors.New("use a literal SSH alias or user@host and a valid operation id")
	}
	if r.Action != "check" && r.Action != "start" && r.Action != "install" {
		return errors.New("action must be check, start or install")
	}
	return validateSSHWorker(
		SSHWorker{
			Name:   "onboarding",
			Host:   r.Host,
			Config: r.Config,
			Socket: defaultSSHSocket(r.Socket),
		},
	)
}

func defaultSSHSocket(s string) string {
	if s == "" {
		return "/placeholder"
	}
	return s
}

func (s *sshOnboarding) begin(r sshRequest) (sshOperation, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if err := validateSSHRequest(r); err != nil {
		return sshOperation{}, err
	}
	if s.closed || s.ctx.Err() != nil {
		return sshOperation{}, errors.New("server is stopping")
	}
	if _, ok := s.records[r.ID]; ok {
		return sshOperation{}, errors.New("operation id already used")
	}
	for _, record := range s.records {
		if record.active {
			return sshOperation{}, errors.New("another SSH operation is running")
		}
	}
	if err := s.confirm(r); err != nil {
		return sshOperation{}, err
	}
	ctx, cancel := context.WithTimeout(s.ctx, 2*time.Minute)
	op := sshOperation{
		ID:     r.ID,
		State:  "running",
		Phase:  "connecting",
		Host:   r.Host,
		Config: r.Config,
	}
	s.records[r.ID] = &sshRecord{op: op, request: r, cancel: cancel, active: true}
	s.order = append(s.order, r.ID)
	if len(s.order) > 32 {
		delete(s.records, s.order[0])
		s.order = s.order[1:]
	}
	s.wg.Go(func() { defer cancel(); s.execute(ctx, r) })
	return op, nil
}

func (s *sshOnboarding) confirm(r sshRequest) error {
	if r.Action == "check" {
		return nil
	}
	p := s.records[r.Previous]
	if p == nil || p.consumed || p.request.Action != "check" || p.request.Host != r.Host ||
		p.request.Config != r.Config ||
		p.request.Socket != r.Socket {
		return errors.New("run a matching check before confirming setup")
	}
	want := "needs_start"
	if r.Action == "install" {
		want = "needs_install"
	}
	if p.op.State != want {
		return errors.New("this check does not permit that setup action")
	}
	p.consumed = true
	return nil
}

func (s *sshOnboarding) update(id, state, phase, message string) {
	s.mu.Lock()
	defer s.mu.Unlock()
	p := s.records[id]
	if p.op.State == "cancelled" {
		return
	}
	p.op.State = state
	p.op.Phase = phase
	p.op.Message = message
}

func (h *handler) sshLocal(w http.ResponseWriter) bool {
	if !h.trusted {
		fail(
			w,
			403,
			CodeForbidden,
			errors.New("SSH onboarding is only available on the local socket"),
		)
		return false
	}
	return true
}

func (h *handler) sshAliases(w http.ResponseWriter, _ *http.Request) {
	if !h.sshLocal(w) {
		return
	}
	home, err := os.UserHomeDir()
	if err != nil {
		fail(w, 500, CodeUnavailable, err)
		return
	}
	_ = json.NewEncoder(w).
		Encode(scanSSHAliases([]string{filepath.Join(home, ".ssh", "config"), "/etc/ssh/ssh_config"}, home))
}

func (h *handler) sshOperations(w http.ResponseWriter, r *http.Request) {
	if !h.sshLocal(w) {
		return
	}
	s := h.config.sshOnboarding
	if s == nil {
		fail(w, 503, CodeUnavailable, errors.New("SSH onboarding is unavailable"))
		return
	}
	if r.Method == http.MethodPost {
		h.sshBegin(w, r, s)
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	p := s.records[r.PathValue("id")]
	if p == nil {
		fail(w, 404, CodeNotFound, errors.New("SSH operation not found"))
		return
	}
	if r.Method == http.MethodDelete && p.op.State == "running" {
		p.cancel()
		p.op.State = "cancelled"
		p.op.Message = sshCancelled(p.request.Action)
	}
	_ = json.NewEncoder(w).Encode(p.op)
}

func (h *handler) sshBegin(w http.ResponseWriter, r *http.Request, s *sshOnboarding) {
	var request sshRequest
	d := json.NewDecoder(http.MaxBytesReader(w, r.Body, 8192))
	d.DisallowUnknownFields()
	if err := d.Decode(&request); err != nil {
		fail(w, 400, CodeInvalid, err)
		return
	}
	op, err := s.begin(request)
	if err != nil {
		fail(w, 400, CodeInvalid, err)
		return
	}
	w.WriteHeader(http.StatusAccepted)
	_ = json.NewEncoder(w).Encode(op)
}

func sshCancelled(action string) string {
	if action != "check" {
		return "Setup cancelled; remote outcome is uncertain. Check the host before retrying."
	}
	return "SSH check cancelled"
}

func (s *sshOnboarding) execute(ctx context.Context, r sshRequest) {
	result, err := s.work(ctx, r)
	s.mu.Lock()
	defer s.mu.Unlock()
	p := s.records[r.ID]
	p.active = false
	if p.op.State == "cancelled" {
		return
	}
	if ctx.Err() != nil {
		p.op.State = "cancelled"
		p.op.Message = sshCancelled(r.Action)
		return
	}
	if err != nil {
		p.op.State = "failed"
		p.op.Message = fmt.Sprint(err)
		if r.Action != "check" {
			p.op.Message += ". Remote outcome may be uncertain; check the host before retrying."
		}
		return
	}
	result.ID = r.ID
	result.Host = r.Host
	result.Config = r.Config
	p.op = result
}

// bindDiscovery retains the checked target and rejects changed confirmation targets.
func (s *sshOnboarding) bindDiscovery(r sshRequest, d sshDiscovery) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if r.Action == "check" {
		s.records[r.ID].discovery = d
		return nil
	}
	previous := s.records[r.Previous]
	if previous == nil || previous.discovery != d {
		return errors.New(
			"remote executable, socket, platform or endpoint changed; run a new check before setup",
		)
	}
	return nil
}
