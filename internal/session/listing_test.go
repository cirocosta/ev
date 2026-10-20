package session

import (
	"context"
	"os"
	"reflect"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

// listWatch remembers a listing and the version read before it.
type listWatch struct {
	m       *Manager
	version uint64
	infos   []Info
}

// check fails when the listing changed while the version held, then
// remembers the listing as of now.
func (w *listWatch) check(t *testing.T, step string) {
	t.Helper()
	version := w.m.ListVersion()
	infos, err := w.m.List()
	if err != nil {
		t.Fatal(err)
	}
	if w.infos != nil && version == w.version && !reflect.DeepEqual(infos, w.infos) {
		t.Fatalf("%s changed the listing at version %d:\nbefore %+v\nafter  %+v",
			step, version, w.infos, infos)
	}
	w.version, w.infos = version, infos
}

// eventually waits until ok holds.
func eventually(t *testing.T, what string, ok func() bool) {
	t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for !ok() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

// blockingAuditor judges a goal's turn only when released.
type blockingAuditor struct{ release chan struct{} }

func (a *blockingAuditor) audit(
	ctx context.Context,
	_ []event.Event,
	_ event.GoalState,
) (*event.Verdict, error) {
	select {
	case <-a.release:
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	return &event.Verdict{Verdict: event.VerdictVerified, Reason: "done"}, nil
}

// TestListVersionCoversEveryChange walks a session through what a
// listing shows, checking after each step that the listing changed only
// with the version.
func TestListVersionCoversEveryChange(t *testing.T) {
	h := newHarness(t,
		call("shell", `{"action":"run","command":"sleep 1","yield_ms":0}`),
		say("started"),
		say("goal done"),
	)
	jev := &blockingAuditor{release: make(chan struct{})}
	h.manager.deps.AuditGoal = jev.audit
	w := &listWatch{m: h.manager}
	w.check(t, "start")

	s := h.create(event.FullAccess)
	w.check(t, "create")
	sub := subscribe(t, s)
	w.check(t, "subscribe")
	s.Claim("a")
	w.check(t, "claim")

	submit(t, s, "a", event.Queue, "run sleep")
	await(t, sub, event.TypeTurnEnd)
	w.check(t, "turn")
	if s.Info().Shells != 1 {
		t.Fatalf("shells = %d", s.Info().Shells)
	}
	eventually(t, "the shell to exit", func() bool { return s.Info().Shells == 0 })
	w.check(t, "shell exit")

	if err := s.SetMeta("a", event.MetaChange{Title: new("Renamed")}); err != nil {
		t.Fatal(err)
	}
	w.check(t, "rename")
	child := h.createChild(event.FullAccess, &event.Parent{Session: s.Info().ID, Call: "c1"})
	w.check(t, "child")

	err := s.Goal("a", event.GoalChange{Action: event.GoalSet, Objective: "Ship it", Budget: 1})
	if err != nil {
		t.Fatal(err)
	}
	eventually(t, "Jev to audit", func() bool {
		g := s.Info().Goal
		return g != nil && g.Status == GoalAuditing
	})
	w.check(t, "audit start")
	close(jev.release)
	awaitGoal(t, s, sub, event.GoalAudit)
	w.check(t, "audit end")

	sub.Close()
	w.check(t, "unsubscribe")
	for _, id := range []string{child.Info().ID, s.Info().ID} {
		session, err := h.manager.Get(id)
		if err != nil {
			t.Fatal(err)
		}
		if err := session.Close("a"); err != nil {
			t.Fatal(err)
		}
		w.check(t, "close")
	}
	if err := h.manager.Delete(context.Background(), child.Info().ID, false, false); err != nil {
		t.Fatal(err)
	}
	w.check(t, "delete")
}

// TestListVersionCoversLoading lists logs that are not loaded, then
// loads one.
func TestListVersionCoversLoading(t *testing.T) {
	h := newHarness(t)
	s := h.create(event.FullAccess)
	id := s.Info().ID
	if err := h.manager.Shutdown(); err != nil {
		t.Fatal(err)
	}
	m, err := NewManager(Deps{Dir: h.manager.deps.Dir, Runtime: h.manager.deps.Runtime})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = m.Shutdown() })
	w := &listWatch{m: m}
	w.check(t, "start")
	if _, err := m.Get(id); err != nil {
		t.Fatal(err)
	}
	w.check(t, "load")
}

// TestListVersionCoversPendingLogs writes a pending log, which a listing
// reads while no session holds it.
func TestListVersionCoversPendingLogs(t *testing.T) {
	h := newHarness(t)
	w := &listWatch{m: h.manager}
	w.check(t, "start")
	id := event.NewID()
	p, err := h.manager.createPending(id)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = p.close() })
	err = p.append(event.Event{Type: event.TypeSession, Session: &event.Session{
		ID: id, Cwd: h.dir, Settings: event.Settings{Model: "fake"},
	}})
	if err != nil {
		t.Fatal(err)
	}
	w.check(t, "pending session")
	err = p.append(event.Event{Type: event.TypeMeta, Meta: &event.MetaChange{Title: new("Named")}})
	if err != nil {
		t.Fatal(err)
	}
	w.check(t, "pending rename")
	if _, err := os.Stat(h.manager.path(id)); err != nil {
		t.Fatal(err)
	}
}
