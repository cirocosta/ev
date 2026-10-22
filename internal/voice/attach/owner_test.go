package attach

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/voice"
	"github.com/cirocosta/ev/internal/voice/audio"
	"github.com/cirocosta/ev/internal/voice/realtime"
)

// fakeVoice is a connected voice session that records what it is told.
type fakeVoice struct {
	cfg     voice.Config
	mu      sync.Mutex
	updates []voice.Update
	muted   bool
	done    chan struct{}
	once    sync.Once
	// gate, when set, holds Close until it closes, as audio devices that
	// take a while to release do.
	gate chan struct{}
}

func (f *fakeVoice) Update(u voice.Update) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.updates = append(f.updates, u)
	return nil
}

func (f *fakeVoice) SetMuted(m bool) { f.mu.Lock(); f.muted = m; f.mu.Unlock() }
func (f *fakeVoice) Close() error {
	f.mu.Lock()
	gate := f.gate
	f.mu.Unlock()
	if gate != nil {
		<-gate
	}
	f.once.Do(func() { close(f.done) })
	return nil
}

func (f *fakeVoice) Done() <-chan struct{} { return f.done }
func (f *fakeVoice) Err() error            { return nil }

func (f *fakeVoice) final(id string) (string, bool) {
	f.mu.Lock()
	defer f.mu.Unlock()
	for _, u := range f.updates {
		if u.ID == id && u.Final {
			return u.Text, true
		}
	}
	return "", false
}

type rig struct {
	t       *testing.T
	manager *session.Manager
	owner   *Owner
	voices  chan *fakeVoice
}

func newRig(t *testing.T, connect error) *rig {
	t.Helper()
	manager, err := session.NewManager(session.Deps{
		Dir: filepath.Join(t.TempDir(), "sessions"),
		Runtime: func(event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: answer("done it"), Window: 100000}, nil
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	r := &rig{t: t, manager: manager, voices: make(chan *fakeVoice, 4)}
	r.owner = New(Config{
		Sessions: manager,
		start: func(_ context.Context, c voice.Config) (voiceSession, error) {
			if connect != nil {
				return nil, connect
			}
			f := &fakeVoice{cfg: c, done: make(chan struct{})}
			r.voices <- f
			return f, nil
		},
	})
	t.Cleanup(func() { r.owner.Close(); _ = manager.Shutdown() })
	return r
}

func (r *rig) session() *session.Session {
	r.t.Helper()
	s, err := r.manager.Create(event.NewID(), r.t.TempDir(), nil,
		event.Settings{Model: "answer", Permissions: event.FullAccess}, nil)
	if err != nil {
		r.t.Fatal(err)
	}
	return s
}

func (r *rig) control(c voice.Control) voice.State {
	r.t.Helper()
	state, err := r.owner.Control("mac", c)
	if err != nil {
		r.t.Fatal(err)
	}
	return state
}

// await waits until the owner's state satisfies ok.
func (r *rig) await(ok func(voice.State) bool) voice.State {
	r.t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		if s := r.owner.State(); ok(s) {
			return s
		}
		time.Sleep(5 * time.Millisecond)
	}
	r.t.Fatalf("state stayed %+v", r.owner.State())
	return voice.State{}
}

func status(want string) func(voice.State) bool {
	return func(s voice.State) bool { return s.Status == want }
}

func TestOwnerStartsMutesMovesAndStops(t *testing.T) {
	r := newRig(t, nil)
	first, second := r.session(), r.session()
	r.control(voice.Control{Action: voice.ActionStart, Session: first.Info().ID})
	r.await(status(voice.StatusLive))
	v := <-r.voices
	if !strings.Contains(v.cfg.Context, "Session "+event.Short(first.Info().ID)) {
		t.Fatalf("handoff = %q", v.cfg.Context)
	}
	if s := r.control(voice.Control{Action: voice.ActionMute}); s.Status != voice.StatusMuted {
		t.Fatalf("mute = %+v", s)
	}
	v.mu.Lock()
	muted := v.muted
	v.mu.Unlock()
	if !muted {
		t.Fatal("the microphone was not muted")
	}
	r.control(voice.Control{Action: voice.ActionStart, Session: second.Info().ID})
	r.await(func(s voice.State) bool {
		return s.Status == voice.StatusLive && s.Session == second.Info().ID
	})
	<-r.voices
	select {
	case <-v.done:
	default:
		t.Fatal("moving voice left the first call open")
	}
	r.control(voice.Control{Action: voice.ActionStop})
	r.await(status(voice.StatusOff))
	if _, err := r.owner.Control("mac", voice.Control{Action: voice.ActionUnmute}); err == nil {
		t.Fatal("unmuted voice that is off")
	}
}

func TestOwnerSubmitsAsItsClientAndReturnsTheResult(t *testing.T) {
	r := newRig(t, nil)
	s := r.session()
	s.Claim("mac")
	r.control(voice.Control{Action: voice.ActionStart, Session: s.Info().ID})
	r.await(status(voice.StatusLive))
	v := <-r.voices
	if err := v.cfg.Submit(voice.Request{
		ID: "del_1", Revision: 1, Text: "do it", HumanText: "please do it",
	}); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for {
		if text, ok := v.final("del_1"); ok {
			if text != "done it" {
				t.Fatalf("final = %q", text)
			}
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("no final result")
		}
		time.Sleep(5 * time.Millisecond)
	}
	if c := s.Info().Controller; c != "mac" {
		t.Fatalf("controller = %q", c)
	}
}

func TestOwnerStopsWhenTheSessionCloses(t *testing.T) {
	r := newRig(t, nil)
	s := r.session()
	r.control(voice.Control{Action: voice.ActionStart, Session: s.Info().ID})
	r.await(status(voice.StatusLive))
	if err := s.Close("mac"); err != nil {
		t.Fatal(err)
	}
	state := r.await(status(voice.StatusOff))
	if state.Error != ErrSessionClosed.Error() {
		t.Fatalf("state = %+v", state)
	}
}

func TestOwnerReportsFailures(t *testing.T) {
	r := newRig(t, errors.New("no subscription"))
	s := r.session()
	r.control(voice.Control{Action: voice.ActionStart, Session: s.Info().ID})
	state := r.await(status(voice.StatusError))
	if state.Error != "no subscription" || state.Session != s.Info().ID {
		t.Fatalf("state = %+v", state)
	}
	if _, err := r.owner.Control(
		"mac",
		voice.Control{Action: voice.ActionStart, Session: "x"},
	); err == nil {
		t.Fatal("started voice on a bad id")
	}
	r.control(voice.Control{Action: voice.ActionStart, Machine: "xps", Session: s.Info().ID})
	if state := r.await(status(voice.StatusError)); !strings.Contains(state.Error, "no tailnet") {
		t.Fatalf("remote without a tailnet: %+v", state)
	}
}

func TestRemoteTargetsNeedACurrentServer(t *testing.T) {
	machines := []server.Machine{
		{Name: "xps", Online: true},
		{Name: "tokyo"},
	}
	for name, want := range map[string]string{
		"xps": "no ev server of API", "tokyo": "offline", "nope": "no machine",
	} {
		if _, _, err := remoteTarget(machines, "mac", name, event.NewID()); err == nil ||
			!strings.Contains(err.Error(), want) {
			t.Fatalf("%s: %v", name, err)
		}
	}
}

func TestVoiceEndpointsNeedTheLocalSocket(t *testing.T) {
	r := newRig(t, nil)
	config := server.Config{Sessions: r.manager, Voice: r.owner}
	h := server.Handler(config, false, "token")
	request := httptest.NewRequest(http.MethodGet, "/v1/voice", nil)
	request.Header.Set("Authorization", "Bearer token")
	request.Header.Set(server.HeaderClient, "phone")
	w := httptest.NewRecorder()
	h.ServeHTTP(w, request)
	if w.Code != http.StatusForbidden {
		t.Fatalf("remote voice = %d %s", w.Code, w.Body)
	}
}

func TestAStartAfterAStopWaitsForTheAudioToBeReleased(t *testing.T) {
	r := newRig(t, nil)
	first, second := r.session(), r.session()
	r.control(voice.Control{Action: voice.ActionStart, Session: first.Info().ID})
	r.await(status(voice.StatusLive))
	v := <-r.voices
	gate := make(chan struct{})
	release := sync.OnceFunc(func() { close(gate) })
	defer release()
	v.mu.Lock()
	v.gate = gate
	v.mu.Unlock()
	r.control(voice.Control{Action: voice.ActionStop})
	r.control(voice.Control{Action: voice.ActionStart, Session: second.Info().ID})
	select {
	case <-r.voices:
		t.Fatal("a second call started while the first held the audio")
	case <-time.After(100 * time.Millisecond):
	}
	release()
	<-r.voices
	r.await(status(voice.StatusLive))
}

func TestStateSaysWhatVoiceHears(t *testing.T) {
	if s := New(Config{}).State(); s.Source != voice.SourceMicrophone {
		t.Fatalf("native = %+v", s)
	}
	o := New(Config{Audio: audio.Config{Input: "in.wav"}})
	if s := o.State(); s.Source != voice.SourceFile {
		t.Fatalf("test input = %+v", s)
	}
}

func TestTheSpokenLineComesBeforeTheTurnItStarts(t *testing.T) {
	r := newRig(t, nil)
	s := r.session()
	s.Claim("mac")
	r.control(voice.Control{Action: voice.ActionStart, Session: s.Info().ID})
	r.await(status(voice.StatusLive))
	v := <-r.voices
	// the service hands over the request before the line is final.
	if err := v.cfg.Submit(voice.Request{
		ID: "del_1", Revision: 1, Text: "do it", HumanText: "please do it",
	}); err != nil {
		t.Fatal(err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for {
		if _, ok := v.final("del_1"); ok {
			break
		}
		if time.Now().After(deadline) {
			t.Fatal("no final result")
		}
		time.Sleep(5 * time.Millisecond)
	}
	v.cfg.Transcript("user", "please do it", true)
	r.control(voice.Control{Action: voice.ActionStop})
	r.await(status(voice.StatusOff))
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	var order []string
	for _, e := range sub.Replay {
		switch {
		case e.Type == event.TypeVoice && e.Voice.Action == event.VoiceUtterance:
			order = append(order, e.Voice.Role+": "+e.Voice.Text)
		case e.Type == event.TypeInput:
			order = append(order, "input")
		}
	}
	want := []string{"user: please do it", "input"}
	if !slices.Equal(order, want) {
		t.Fatalf("order = %q, want %q", order, want)
	}
}

func TestResolveDoesNotHoldOwnerLock(t *testing.T) {
	r := newRig(t, nil)
	entered, release := make(chan struct{}), make(chan struct{})
	r.owner.cfg.Resolve = func() (realtime.TokenSource, string, error) {
		close(entered)
		<-release
		return nil, "ember", nil
	}
	s := r.session()
	r.control(voice.Control{Action: voice.ActionStart, Session: s.Info().ID})
	select {
	case <-entered:
	case <-time.After(5 * time.Second):
		t.Fatal("resolver did not start")
	}
	read := make(chan struct{})
	go func() { r.owner.State(); close(read) }()
	select {
	case <-read:
	case <-time.After(time.Second):
		close(release)
		t.Fatal("resolver blocked owner")
	}
	close(release)
	r.await(status(voice.StatusLive))
	f := <-r.voices
	if f.cfg.Voice != "ember" || r.owner.State().Voice != "ember" {
		t.Fatalf("resolved voice: %q state: %+v", f.cfg.Voice, r.owner.State())
	}
}
