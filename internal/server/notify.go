package server

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"slices"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/notify"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

// ReadRequest marks notifications read: those of IDs, or all.
type ReadRequest struct {
	IDs []string `json:"ids,omitzero"`
	All bool     `json:"all,omitzero"`
}

// DismissRequest removes a notification.
type DismissRequest struct {
	ID string `json:"id"`
}

// ActRequest runs one action of a notification. Claim takes control of
// the session first, when another client has it.
type ActRequest struct {
	ID     string `json:"id"`
	Action string `json:"action"`
	Claim  bool   `json:"claim,omitzero"`
}

// Verdicts answers GET /v1/sessions/{id}/verdicts: Jev's verdicts on the
// session's turns, oldest first.
type Verdicts struct {
	Verdicts []event.Verdict `json:"verdicts"`
}

const (
	// checkingFor is how long after a turn ends a listing says Jev is
	// checking it; a verdict that takes longer waited for the budget.
	checkingFor = 10 * time.Minute
)

var errNoNotifications = errors.New("this server keeps no notifications")

func (h *handler) center(w http.ResponseWriter, r *http.Request) (*notify.Center, bool) {
	if _, ok := clientOf(w, r); !ok {
		return nil, false
	}
	if h.config.Notifications == nil {
		fail(w, http.StatusNotFound, CodeNotFound, errNoNotifications)
		return nil, false
	}
	return h.config.Notifications, true
}

func (h *handler) notifications(w http.ResponseWriter, r *http.Request) {
	if c, ok := h.center(w, r); ok {
		reply(w, c.List())
	}
}

// notificationEvents streams the notifications: a snapshot, then each
// change, one JSON frame per line, with keep-alives.
func (h *handler) notificationEvents(w http.ResponseWriter, r *http.Request) {
	c, ok := h.center(w, r)
	if !ok {
		return
	}
	sub := c.Subscribe()
	defer sub.Close()
	w.Header().Set("Content-Type", "application/x-ndjson")
	w.Header().Set("Cache-Control", "no-store")
	out := &frameWriter{encoder: json.NewEncoder(w), controller: http.NewResponseController(w)}
	snapshot := notify.Frame{
		Type:          notify.FrameSnapshot,
		Version:       sub.Snapshot.Version,
		Notifications: sub.Snapshot.Notifications,
	}
	if snapshot.Notifications == nil {
		snapshot.Notifications = []*notify.Notification{}
	}
	if out.send(snapshot) != nil {
		return
	}
	ticker := time.NewTicker(keepAlive)
	defer ticker.Stop()
	for pumpFrames(r.Context(), out, sub.C, ticker.C) {
	}
}

func pumpFrames(
	ctx context.Context,
	w *frameWriter,
	frames <-chan notify.Frame,
	ticks <-chan time.Time,
) bool {
	select {
	case f, ok := <-frames:
		return ok && w.send(f) == nil
	case <-ticks:
		return w.send(notify.Frame{Type: notify.FramePing}) == nil
	case <-ctx.Done():
		return false
	}
}

type frameWriter struct {
	encoder    *json.Encoder
	controller *http.ResponseController
}

func (w *frameWriter) send(f notify.Frame) error {
	_ = w.controller.SetWriteDeadline(time.Now().Add(writeDeadline))
	if err := w.encoder.Encode(f); err != nil {
		return err
	}
	return w.controller.Flush()
}

func (h *handler) readNotifications(w http.ResponseWriter, r *http.Request) {
	c, ok := h.center(w, r)
	var request ReadRequest
	if !ok || !decode(w, r, &request) {
		return
	}
	c.Read(request.IDs, request.All)
	reply(w, struct{}{})
}

func (h *handler) dismissNotification(w http.ResponseWriter, r *http.Request) {
	c, ok := h.center(w, r)
	var request DismissRequest
	if !ok || !decode(w, r, &request) {
		return
	}
	notFound(w, c.Dismiss(request.ID))
}

// act runs an action of a notification on its session, as the session's
// own endpoints would, and records that it was answered.
func (h *handler) act(w http.ResponseWriter, r *http.Request) {
	c, ok := h.center(w, r)
	var request ActRequest
	if !ok || !decode(w, r, &request) {
		return
	}
	client := r.Header.Get(HeaderClient)
	n, found := c.Get(request.ID)
	if !found {
		notFound(w, notify.ErrNotFound)
		return
	}
	i := slices.IndexFunc(n.Actions, func(a notify.Action) bool { return a.ID == request.Action })
	if i < 0 {
		fail(
			w,
			http.StatusBadRequest,
			CodeInvalid,
			errors.New("the notification offers no such action"),
		)
		return
	}
	action := n.Actions[i]
	switch action.Effect {
	case notify.EffectDismiss:
		notFound(w, c.Dismiss(n.ID))
		return
	case notify.EffectOpen:
		c.Read([]string{n.ID}, false)
		reply(w, struct{}{})
		return
	}
	s, err := h.config.Sessions.Get(n.Target.Session)
	if err != nil {
		failWith(w, err)
		return
	}
	if request.Claim {
		s.Claim(client)
	}
	if err := perform(s, client, action); err != nil {
		failWith(w, err)
		return
	}
	c.Resolve(n.ID, action.Done())
	reply(w, struct{}{})
}

// perform runs an action's effect on its session for client.
func perform(s *session.Session, client string, a notify.Action) error {
	switch a.Effect {
	case notify.EffectApprove, notify.EffectDeny:
		return s.Decide(client, event.Decision{
			Approval: a.Approval, Approved: a.Effect == notify.EffectApprove,
		})
	case notify.EffectAnswer:
		return s.Answer(client, event.Answer{
			Question: a.Question, Answers: []event.Reply{{Options: []int{a.Option}}},
		})
	case notify.EffectSteer, notify.EffectRetry:
		return s.Submit(client, event.Input{ID: event.NewID(), Text: a.Text, Mode: event.Queue})
	case notify.EffectResumeGoal:
		return s.Goal(client, event.GoalChange{Action: event.GoalResume})
	case notify.EffectClearGoal:
		return s.Goal(client, event.GoalChange{Action: event.GoalClear})
	}
	return errors.New("the action has an effect this server does not run")
}

func notFound(w http.ResponseWriter, err error) {
	if errors.Is(err, notify.ErrNotFound) {
		fail(w, http.StatusNotFound, CodeNotFound, err)
		return
	}
	done(w, err)
}

// verdicts lists Jev's verdicts on a session's turns.
func (h *handler) verdicts(w http.ResponseWriter, r *http.Request) {
	if _, ok := clientOf(w, r); !ok {
		return
	}
	id := r.PathValue("id")
	if !event.ValidID(id) {
		failWith(w, session.ErrNotFound)
		return
	}
	out := Verdicts{Verdicts: []event.Verdict{}}
	if h.config.Results != nil {
		result, err := h.config.Results.Get(routine.JevName, id)
		if err != nil {
			failWith(w, err)
			return
		}
		if all := routine.Verdicts(result); all != nil {
			out.Verdicts = all
		}
	}
	reply(w, out)
}

// audits fills each session's verdict on its last turn: Jev's, the
// error that kept Jev from one, or "checking" while one is due.
func (h *handler) audits(infos []session.Info, now time.Time) {
	if h.config.Results == nil {
		return
	}
	for i := range infos {
		infos[i].Jev = h.audit(infos[i], now)
	}
}

// audited reports whether Jev audits a session's last turn: one that
// ended done in an idle session that is not a subagent.
func audited(info session.Info) bool {
	end := info.Ended
	return end != nil && end.Status == event.Done && info.Parent == nil &&
		info.Status == session.StatusIdle
}

// goalAudit is the verdict on the last turn of a session whose goal
// audits its own turns, and whether the goal speaks for the turn.
func goalAudit(info session.Info) (*event.Verdict, bool) {
	g, end := info.Goal, info.Ended
	if g == nil || end == nil {
		return nil, false
	}
	switch v := g.Last(); {
	case v != nil && v.Turn == end.Turn:
		return v, true
	case g.Status == session.GoalAuditing:
		return &event.Verdict{Turn: end.Turn, Ended: end.Time, Verdict: event.VerdictChecking}, true
	}
	return nil, g.Active()
}

func (h *handler) audit(info session.Info, now time.Time) *event.Verdict {
	if v, ok := goalAudit(info); ok {
		return v
	}
	end := info.Ended
	if !audited(info) {
		return nil
	}
	result, err := h.config.Results.Get(routine.JevName, info.ID)
	if err != nil {
		return nil
	}
	if v := routine.LastVerdict(result); v != nil && v.Turn == end.Turn {
		return v
	}
	if !h.config.Audits || end.Turn == "" {
		return nil
	}
	if result != nil && result.Marker == end.Turn && result.Error != "" {
		return &event.Verdict{
			Turn: end.Turn, Ended: end.Time, Verdict: event.VerdictUnavailable,
			Reason: result.Error, Time: result.Time,
		}
	}
	if now.Sub(end.Time) > checkingFor {
		return nil
	}
	return &event.Verdict{Turn: end.Turn, Ended: end.Time, Verdict: event.VerdictChecking}
}
