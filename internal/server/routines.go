package server

import (
	"encoding/json"
	"errors"
	"net/http"
	"time"

	"github.com/cirocosta/ev/internal/routine"
)

// Routines answers GET /v1/routines: the user's routines on this server.
type Routines struct {
	Routines []RoutineView `json:"routines"`
}

// RoutineView is a routine with what a client shows of it: its schedule
// in words, its next run, and its last.
type RoutineView struct {
	routine.Job
	Describe string     `json:"describe"`
	Next     *time.Time `json:"next,omitzero"`
	Last     *LastRun   `json:"last,omitzero"`
}

// LastRun is how a routine last ran: when, the session it started, and
// why it could not start one.
type LastRun struct {
	Time    time.Time `json:"time"`
	Session string    `json:"session,omitzero"`
	Error   string    `json:"error,omitzero"`
}

// RoutineRequest names a routine to run now or delete.
type RoutineRequest struct {
	ID string `json:"id"`
}

// PreviewRequest asks how a schedule reads and when it runs.
type PreviewRequest struct {
	Schedule routine.Schedule `json:"schedule"`
}

// Preview answers a PreviewRequest: the schedule in words and its next
// runs, or why it is invalid.
type Preview struct {
	Describe string      `json:"describe,omitzero"`
	Next     []time.Time `json:"next,omitzero"`
	Error    string      `json:"error,omitzero"`
}

// RoutinesConfig serves the user's routines.
type RoutinesConfig struct {
	Jobs *routine.Jobs
	Runs *routine.Runs
	// Wake has the scheduler look for due routines now.
	Wake func()
}

var errNoRoutines = errors.New("this server keeps no routines")

func (h *handler) routines(w http.ResponseWriter, r *http.Request) (*RoutinesConfig, bool) {
	if _, ok := clientOf(w, r); !ok {
		return nil, false
	}
	if h.config.Routines == nil {
		fail(w, http.StatusNotFound, CodeNotFound, errNoRoutines)
		return nil, false
	}
	return h.config.Routines, true
}

func (h *handler) listRoutines(w http.ResponseWriter, r *http.Request) {
	rc, ok := h.routines(w, r)
	if !ok {
		return
	}
	out := Routines{Routines: []RoutineView{}}
	for _, job := range rc.Jobs.List() {
		out.Routines = append(out.Routines, h.view(rc, job))
	}
	reply(w, out)
}

func (h *handler) view(rc *RoutinesConfig, job routine.Job) RoutineView {
	v := RoutineView{Job: job, Describe: job.Schedule.Describe()}
	if next, ok := rc.Runs.Next(job); ok {
		v.Next = &next
	}
	if h.config.Results == nil {
		return v
	}
	last, err := h.config.Results.Get(routine.JobsName, job.ID)
	if err != nil || last == nil {
		return v
	}
	v.Last = &LastRun{Time: last.Time, Error: last.Error}
	var data routine.RunData
	if len(last.Data) > 0 && json.Unmarshal(last.Data, &data) == nil {
		v.Last.Session = data.Session
	}
	return v
}

// putRoutine adds or changes a routine; the repository of its directory
// is the server's to fill.
func (h *handler) putRoutine(w http.ResponseWriter, r *http.Request) {
	rc, ok := h.routines(w, r)
	var job routine.Job
	if !ok || !decode(w, r, &job) {
		return
	}
	job.Repo = originOf(job.Cwd)
	saved, err := rc.Jobs.Put(r.Context(), job, time.Now())
	if err != nil {
		fail(w, http.StatusBadRequest, CodeInvalid, err)
		return
	}
	if rc.Wake != nil {
		rc.Wake()
	}
	reply(w, h.view(rc, saved))
}

func (h *handler) deleteRoutine(w http.ResponseWriter, r *http.Request) {
	rc, ok := h.routines(w, r)
	var request RoutineRequest
	if !ok || !decode(w, r, &request) {
		return
	}
	routineDone(w, rc.Jobs.Delete(r.Context(), request.ID))
}

// runRoutine runs a routine now, whatever its schedule; the session
// shows within a moment, as the scheduler starts it.
func (h *handler) runRoutine(w http.ResponseWriter, r *http.Request) {
	rc, ok := h.routines(w, r)
	var request RoutineRequest
	if !ok || !decode(w, r, &request) {
		return
	}
	if err := rc.Runs.RunNow(request.ID); err != nil {
		routineDone(w, err)
		return
	}
	if rc.Wake != nil {
		rc.Wake()
	}
	reply(w, struct{}{})
}

// previewRoutine says how a schedule reads and when it runs next, so an
// editor can show it as the user types.
func (h *handler) previewRoutine(w http.ResponseWriter, r *http.Request) {
	var request PreviewRequest
	if _, ok := h.routines(w, r); !ok || !decode(w, r, &request) {
		return
	}
	s := request.Schedule
	if err := s.Check(); err != nil {
		reply(w, Preview{Error: err.Error()})
		return
	}
	out := Preview{Describe: s.Describe()}
	at := time.Now()
	for range 3 {
		next, err := s.Next(at)
		if err != nil {
			break
		}
		out.Next = append(out.Next, next)
		at = next
	}
	reply(w, out)
}

func routineDone(w http.ResponseWriter, err error) {
	if errors.Is(err, routine.ErrNoJob) {
		fail(w, http.StatusNotFound, CodeNotFound, err)
		return
	}
	done(w, err)
}
