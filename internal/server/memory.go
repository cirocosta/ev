package server

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"slices"
	"strconv"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/session"
)

// CodeSimilar refuses a fact close to one its scope holds.
const CodeSimilar = "similar"

// MemoryReply answers GET /v1/memory: facts, the store's sequence number
// to watch from, the machine's name, and the project of a session.
type MemoryReply struct {
	Facts   []event.Fact `json:"facts"`
	Seq     uint64       `json:"seq"`
	Epoch   string       `json:"epoch"`
	Machine string       `json:"machine,omitzero"`
	Project string       `json:"project,omitzero"`
	// Tidied holds the reason of consolidation's last change of a fact,
	// by fact id.
	Tidied map[string]memory.Tidy `json:"tidied,omitzero"`
	// Replaced holds, for each forgotten fact listed that consolidation
	// merged into another, that fact's id.
	Replaced map[string]string `json:"replaced,omitzero"`
}

// AddFactRequest adds a fact as a person. A session fact names its
// session as its scope; Force adds it even when a similar one exists.
type AddFactRequest struct {
	memory.Draft
	Force bool `json:"force,omitzero"`
}

// ChangeFactRequest changes a fact. Session names the session of a
// session fact, and of a fact that moves into a session; Revert restores
// the version written at that time.
type ChangeFactRequest struct {
	memory.Edit
	Session string     `json:"session,omitzero"`
	Revert  *time.Time `json:"revert,omitzero"`
}

// FactHistory answers GET /v1/memory/facts/{id}/history.
type FactHistory struct {
	Versions []event.Version `json:"versions"`
}

func (h *handler) memoryRoutes(mux *http.ServeMux) {
	mux.HandleFunc("GET /v1/memory", h.memoryList)
	mux.HandleFunc("POST /v1/memory/facts", h.memoryAdd)
	mux.HandleFunc("POST /v1/memory/facts/{id}", h.memoryChange)
	mux.HandleFunc("GET /v1/memory/facts/{id}/history", h.memoryHistory)
	mux.HandleFunc("GET /v1/memory/watch", h.memoryWatch)
	mux.HandleFunc("GET /v1/memory/proposals", h.memoryProposals)
	mux.HandleFunc("POST /v1/memory/proposals/{id}", h.memoryDecide)
	mux.HandleFunc("GET /v1/memory/digest", h.memoryDigest)
	mux.HandleFunc("GET /v1/memory/versions", h.memoryVersions)
}

// store returns the memory store and the client that asks, or fails the
// request when memory is off.
func (h *handler) store(w http.ResponseWriter, r *http.Request) (*memory.Store, string, bool) {
	client, ok := clientOf(w, r)
	if !ok {
		return nil, "", false
	}
	if h.config.Memory == nil {
		fail(w, http.StatusNotFound, CodeNotFound, errors.New("memory is off on this server"))
		return nil, "", false
	}
	return h.config.Memory, client, true
}

func (h *handler) memoryList(w http.ResponseWriter, r *http.Request) {
	store, _, ok := h.store(w, r)
	if !ok {
		return
	}
	query := r.URL.Query()
	all := query.Get("all") == "1"
	out := MemoryReply{
		Seq: store.Seq(), Epoch: store.Epoch, Machine: store.Machine, Facts: []event.Fact{},
	}
	level, scope := query.Get("level"), query.Get("scope")
	if id := query.Get("session"); id != "" {
		level, scope = "", id
	}
	switch {
	case level == "":
		s, err := h.config.Sessions.Get(scope)
		if err != nil {
			failWith(w, err)
			return
		}
		out.Project = s.Project()
		out.Facts = append(out.Facts, s.Facts(all)...)
		if out.Project != "" {
			out.Facts = append(out.Facts, store.Facts(event.LevelProject, out.Project, all)...)
		}
		out.Facts = append(out.Facts, store.Facts(event.LevelMachine, "", all)...)
	case level == event.LevelSession:
		s, err := h.config.Sessions.Get(scope)
		if err != nil {
			failWith(w, err)
			return
		}
		out.Facts = append(out.Facts, s.Facts(all)...)
	case event.ValidLevel(level):
		out.Facts = append(out.Facts, store.Facts(level, scope, all)...)
	default:
		fail(w, http.StatusBadRequest, CodeInvalid,
			errors.New("level is session, project, or machine; or give a session"))
		return
	}
	explain(store, &out, all)
	reply(w, out)
}

// explain says which listed facts consolidation changed last and, of
// the forgotten ones listed with all, which it merged into another.
func explain(store *memory.Store, out *MemoryReply, all bool) {
	ids := make([]string, len(out.Facts))
	for i, f := range out.Facts {
		ids[i] = f.ID
	}
	out.Tidied = store.Tidied(ids)
	if all {
		out.Replaced = store.Replaced(ids)
	}
}

func (h *handler) memoryAdd(w http.ResponseWriter, r *http.Request) {
	store, client, ok := h.store(w, r)
	if !ok {
		return
	}
	var request AddFactRequest
	if !decode(w, r, &request) {
		return
	}
	by := event.FactSource{Client: client}
	if request.Level != event.LevelSession {
		v, err := store.Add(request.Draft, by, request.Force)
		memoryReply(w, v.Fact, err)
		return
	}
	s, err := h.config.Sessions.Get(request.Scope)
	if err != nil {
		failWith(w, err)
		return
	}
	by.Machine = store.Machine
	f, err := s.AddFact(request.Draft, by, request.Force)
	memoryReply(w, f, err)
}

func (h *handler) memoryChange(w http.ResponseWriter, r *http.Request) {
	store, client, ok := h.store(w, r)
	if !ok {
		return
	}
	var request ChangeFactRequest
	if !decode(w, r, &request) {
		return
	}
	id := r.PathValue("id")
	by := event.FactSource{Client: client, Machine: store.Machine}
	// a session's fact is found in its session first: the store may keep
	// the tombstone of the fact's move into it.
	if request.Session != "" {
		s, err := h.config.Sessions.Get(request.Session)
		if err != nil {
			failWith(w, err)
			return
		}
		if sessionFact(s, id) {
			f, err := h.changeSession(s, id, request, by)
			memoryReply(w, f, err)
			return
		}
	}
	f, err := h.changeStored(store, id, request, by)
	memoryReply(w, f, err)
}

// sessionFact reports whether s holds the fact with id, forgotten or
// not; a fact it moved elsewhere it no longer holds.
func sessionFact(s *session.Session, id string) bool {
	for _, f := range s.Facts(true) {
		if f.ID == id {
			return f.Level == event.LevelSession
		}
	}
	return false
}

func (h *handler) changeSession(
	s *session.Session,
	id string,
	request ChangeFactRequest,
	by event.FactSource,
) (event.Fact, error) {
	if request.Revert != nil {
		return s.RevertFact(id, *request.Revert, by)
	}
	return s.ChangeFact(id, request.Edit, by)
}

// changeStored changes a machine or project fact. A move into a session
// writes the fact to the session's log first, then the tombstone to the
// store, so that a failure never loses the fact.
func (h *handler) changeStored(
	store *memory.Store,
	id string,
	request ChangeFactRequest,
	by event.FactSource,
) (event.Fact, error) {
	if request.Revert != nil {
		versions, err := store.Revert(id, *request.Revert, by)
		if err != nil {
			return event.Fact{}, err
		}
		return versions[len(versions)-1].Fact, nil
	}
	if request.Level != event.LevelSession {
		versions, err := store.Change(id, request.Edit, by)
		if err != nil {
			return event.Fact{}, err
		}
		return versions[len(versions)-1].Fact, nil
	}
	return h.moveIn(store, id, request, by)
}

// moveIn moves a stored fact into a session.
func (h *handler) moveIn(
	store *memory.Store,
	id string,
	request ChangeFactRequest,
	by event.FactSource,
) (event.Fact, error) {
	s, err := h.config.Sessions.Get(cmp.Or(request.Session, request.Scope))
	if err != nil {
		return event.Fact{}, err
	}
	f, ok := store.Get(id)
	if !ok || f.Forgotten {
		return event.Fact{}, memory.ErrNotFound
	}
	request.Scope = s.Info().ID
	v, err := memory.Apply(f, request.Edit, by, memory.After(f.Updated, time.Now()))
	if err != nil {
		return event.Fact{}, err
	}
	moved, err := s.TakeFact(v)
	if err != nil {
		return event.Fact{}, err
	}
	_, err = store.Change(id, request.Edit, by)
	return moved, err
}

func (h *handler) memoryHistory(w http.ResponseWriter, r *http.Request) {
	store, _, ok := h.store(w, r)
	if !ok {
		return
	}
	id := r.PathValue("id")
	versions := store.History(id)
	if sid := r.URL.Query().Get("session"); sid != "" {
		s, err := h.config.Sessions.Get(sid)
		if err != nil {
			failWith(w, err)
			return
		}
		versions = append(s.FactHistory(id), versions...)
		slices.SortStableFunc(versions, func(a, b event.Version) int {
			return a.Updated.Compare(b.Updated)
		})
	}
	if len(versions) == 0 {
		failWith(w, memory.ErrNotFound)
		return
	}
	reply(w, FactHistory{Versions: versions})
}

// memoryWatch streams the store's versions after a sequence number, then
// new ones as they are written, one JSON object per line, with a ping
// object, {"seq":0}, when nothing happens. Session facts change in their
// session's event stream instead.
func (h *handler) memoryWatch(w http.ResponseWriter, r *http.Request) {
	store, _, ok := h.store(w, r)
	if !ok {
		return
	}
	after, err := strconv.ParseUint(cmp.Or(r.URL.Query().Get("after"), "0"), 10, 64)
	if err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, errors.New("after must be a sequence number"))
		return
	}
	watcher := store.Watch(after)
	defer watcher.Close()
	w.Header().Set("Content-Type", "application/x-ndjson")
	w.Header().Set("Cache-Control", "no-store")
	out := &versionWriter{encoder: json.NewEncoder(w), controller: http.NewResponseController(w)}
	for _, v := range watcher.Replay {
		if out.send(v) != nil {
			return
		}
	}
	if out.send(event.Version{}) != nil {
		return
	}
	ticker := time.NewTicker(keepAlive)
	defer ticker.Stop()
	for out.next(r.Context(), watcher.C, ticker.C) {
	}
}

type versionWriter struct {
	encoder    *json.Encoder
	controller *http.ResponseController
}

// next writes the next version or ping and reports whether the stream
// goes on.
func (w *versionWriter) next(
	ctx context.Context,
	versions <-chan event.Version,
	ticks <-chan time.Time,
) bool {
	select {
	case v, ok := <-versions:
		return ok && w.send(v) == nil
	case <-ticks:
		return w.send(event.Version{}) == nil
	case <-ctx.Done():
		return false
	}
}

func (w *versionWriter) send(v event.Version) error {
	_ = w.controller.SetWriteDeadline(time.Now().Add(writeDeadline))
	if err := w.encoder.Encode(v); err != nil {
		return err
	}
	return w.controller.Flush()
}

// memoryReply answers a change with the fact as it is now.
func memoryReply(w http.ResponseWriter, f event.Fact, err error) {
	var similar *memory.Similar
	switch {
	case errors.As(err, &similar):
		fail(w, http.StatusConflict, CodeSimilar, err)
	case errors.Is(err, memory.ErrNotFound):
		fail(w, http.StatusNotFound, CodeNotFound, err)
	case err != nil:
		failWith(w, err)
	default:
		reply(w, f)
	}
}

// Proposals answers GET /v1/memory/proposals: the open proposals of
// consolidation, oldest first.
type Proposals struct {
	Proposals []memory.Proposal `json:"proposals"`
}

// DecideRequest accepts or rejects a proposal.
type DecideRequest struct {
	Accept bool `json:"accept"`
}

func (h *handler) memoryProposals(w http.ResponseWriter, r *http.Request) {
	store, _, ok := h.store(w, r)
	if !ok {
		return
	}
	proposals := store.Proposals()
	if proposals == nil {
		proposals = []memory.Proposal{}
	}
	reply(w, Proposals{Proposals: proposals})
}

// memoryDecide applies an accepted proposal, as the person who accepted
// it, then records the decision; a proposal that no longer applies stays
// open for a person to reject.
func (h *handler) memoryDecide(w http.ResponseWriter, r *http.Request) {
	store, client, ok := h.store(w, r)
	if !ok {
		return
	}
	var request DecideRequest
	if !decode(w, r, &request) {
		return
	}
	p, ok := store.Proposal(r.PathValue("id"))
	if !ok || p.Status != memory.ProposalOpen {
		fail(
			w,
			http.StatusNotFound,
			CodeNotFound,
			errors.New("no open proposal "+r.PathValue("id")),
		)
		return
	}
	if request.Accept {
		if err := h.applyProposal(
			store,
			p,
			event.FactSource{Client: client, Machine: store.Machine},
		); err != nil {
			memoryReply(w, event.Fact{}, err)
			return
		}
	}
	decided, err := store.Decide(p.ID, request.Accept, client)
	if err != nil {
		failWith(w, err)
		return
	}
	reply(w, decided)
}

func (h *handler) applyProposal(store *memory.Store, p memory.Proposal, by event.FactSource) error {
	edit := memory.Edit{Reason: p.Reason}
	switch p.Kind {
	case memory.ProposePromote:
		edit.Level, edit.Scope = p.Level, p.Scope
	case memory.ProposeForget:
		forgotten := true
		edit.Forgotten = &forgotten
	default:
		return fmt.Errorf("unknown proposal kind %q", p.Kind)
	}
	if p.Session == "" {
		_, err := store.Change(p.Fact, edit, by)
		return err
	}
	s, err := h.config.Sessions.Get(p.Session)
	if err != nil {
		return err
	}
	_, err = s.ChangeFact(p.Fact, edit, by)
	return err
}
