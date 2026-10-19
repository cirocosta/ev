package subagent

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/tool"
)

// fake answers by the task, the first user message: "block" waits until
// interrupted, "fail" fails, "big" answers 40000 bytes, "shell" runs a
// command first, and anything else is echoed.
type fake struct {
	started chan string
}

func (fake) Model() string { return "fake" }

func (f fake) Complete(
	ctx context.Context,
	request llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	task := request.Messages[0].Text
	if last := request.Messages[len(request.Messages)-1]; last.Role == llm.Tool {
		return answer("after: " + last.Text), nil
	}
	f.started <- task
	switch task {
	case "block":
		<-ctx.Done()
		return llm.Response{}, ctx.Err()
	case "fail":
		return llm.Response{}, errors.New("model exploded")
	case "big":
		return answer(strings.Repeat("a", 20000) + strings.Repeat("b", 20000)), nil
	case "shell":
		call := llm.ToolCall{
			ID: "c1", Name: "shell",
			Arguments: json.RawMessage(`{"action":"run","command":"echo hi"}`),
		}
		return llm.Response{
			Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}},
		}, nil
	}
	return answer("answer: " + task), nil
}

func answer(text string) llm.Response {
	return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: text}}
}

// world is this machine, "mac", whose server listens on a socket, and
// another machine, "xps", whose server can freeze.
type world struct {
	socket  string
	started chan string
	remote  *httptest.Server
	frozen  atomic.Bool
	// thaw releases frozen requests at cleanup: a request whose body was
	// not read never sees its context end.
	thaw chan struct{}
	// cursor refuses the next resumed event stream of the other machine.
	cursor  atomic.Bool
	streams atomic.Int32
	// decideFails fails this many of the other machine's next decisions,
	// in turn with a refusal that clears, a proxy error, and a drop.
	decideFails atomic.Int32
	runner      *Runner
}

func newWorld(t *testing.T) *world {
	t.Helper()
	w := &world{started: make(chan string, 16), thaw: make(chan struct{})}
	remote := w.handler(t, "xps")
	w.remote = httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		if w.frozen.Load() {
			select {
			case <-r.Context().Done():
			case <-w.thaw:
			}
			return
		}
		if strings.HasSuffix(r.URL.Path, "/events") {
			w.streams.Add(1)
		}
		if strings.HasSuffix(r.URL.Path, "/decide") {
			if n := w.decideFails.Add(-1); n >= 0 {
				failDecision(rw, n)
				return
			}
		}
		if r.URL.Query().Get("after") > "0" && w.cursor.CompareAndSwap(true, false) {
			rw.WriteHeader(http.StatusConflict)
			_ = json.NewEncoder(rw).Encode(server.ErrorBody{Error: "lost", Code: server.CodeCursor})
			return
		}
		remote.ServeHTTP(rw, r)
	}))
	t.Cleanup(func() {
		w.frozen.Store(false)
		close(w.thaw)
		w.remote.CloseClientConnections()
		w.remote.Close()
	})
	mux := http.NewServeMux()
	mux.HandleFunc("GET /v1/machines", func(rw http.ResponseWriter, _ *http.Request) {
		_ = json.NewEncoder(rw).Encode(w.machines())
	})
	mux.Handle("/", w.handler(t, "mac"))
	dir, err := os.MkdirTemp("", "evsub")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	w.socket = filepath.Join(dir, "ev.sock")
	listener, err := net.Listen("unix", w.socket)
	if err != nil {
		t.Fatal(err)
	}
	local := &http.Server{Handler: mux}
	go func() { _ = local.Serve(listener) }()
	t.Cleanup(func() { _ = local.Close() })
	w.runner = New(w.socket)
	return w
}

// handler serves the API of a machine called name.
func (w *world) handler(t *testing.T, name string) http.Handler {
	t.Helper()
	manager, err := session.NewManager(session.Deps{
		Dir:      filepath.Join(t.TempDir(), "sessions"),
		Provider: func(event.Settings) (llm.Provider, error) { return fake{w.started}, nil },
		Window:   func(string) int { return 100000 },
	})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	return server.Handler(server.Config{
		Sessions: manager,
		Defaults: event.Settings{Model: "fake", Permissions: event.FullAccess},
		Dir:      t.TempDir(),
		Build:    "test",
		Name:     name,
	}, true, "")
}

func (w *world) machines() []server.Machine {
	return []server.Machine{
		{Name: "mac", OS: "macOS", Online: true, Self: true, Host: &server.Host{
			OS: "darwin", Arch: "arm64", CPUs: 8, Load1: 1.25, MemTotal: 16 << 30, Dir: "/Users/c",
		}},
		{Name: "old", OS: "linux", Online: false},
		{Name: "pixel", OS: "android", Online: true},
		{
			Name: "xps", DNS: "xps.tail.ts.net.", OS: "linux", Online: true, URL: w.remote.URL,
			Host: &server.Host{
				OS:           "linux",
				Arch:         "amd64",
				CPUs:         16,
				Load1:        0.42,
				MemTotal:     32 << 30,
				MemAvailable: 23 << 30,
				Sessions:     server.Counts{Running: 1, Idle: 3},
				Dir:          "/home/c",
			},
		},
	}
}

func (w *world) local(id string) *client.Client { return client.Socket(w.socket, id) }

func (w *world) xps(t *testing.T, id string) *client.Client {
	t.Helper()
	c, err := client.Remote(w.remote.URL, "", id)
	if err != nil {
		t.Fatal(err)
	}
	return c
}

// waitStarted waits until a model call starts for task.
func (w *world) waitStarted(t *testing.T, task string) {
	t.Helper()
	for {
		select {
		case got := <-w.started:
			if got == task {
				return
			}
		case <-time.After(10 * time.Second):
			t.Fatalf("no model call for %q", task)
		}
	}
}

func newCall(t *testing.T, id string) tool.Call {
	return tool.Call{
		ID: id, Session: event.NewID(), Dir: t.TempDir(), Permissions: event.FullAccess,
	}
}

func (w *world) run(t *testing.T, call tool.Call, request tool.SubagentRequest) (string, bool) {
	t.Helper()
	r := w.result(t, call, request)
	return r.Text, r.Failed
}

func (w *world) result(t *testing.T, call tool.Call, request tool.SubagentRequest) tool.Result {
	t.Helper()
	ctx, cancel := context.WithTimeout(t.Context(), 20*time.Second)
	defer cancel()
	return w.runner.Run(ctx, call, request)
}

// events returns the persisted events of a session.
func events(t *testing.T, c *client.Client, id string) []event.Event {
	t.Helper()
	var all []event.Event
	errLive := errors.New("live")
	err := c.Follow(t.Context(), client.FollowOptions{Session: id}, func(e event.Event) error {
		if e.Type == event.TypeLive {
			return errLive
		}
		all = append(all, e)
		return nil
	})
	if !errors.Is(err, errLive) {
		t.Fatal(err)
	}
	return all
}

func count(all []event.Event, kind string) int {
	n := 0
	for _, e := range all {
		if e.Type == kind {
			n++
		}
	}
	return n
}

func TestLocalChildAnswers(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "call_1")
	var mu sync.Mutex
	var activity []string
	call.Activity = func(text string) {
		mu.Lock()
		defer mu.Unlock()
		activity = append(activity, text)
	}
	request := tool.SubagentRequest{Task: "hello"}
	result, failed := w.run(t, call, request)
	child := event.ChildID(call.Session, call.ID)
	header := "subagent " + child[:12] + " on mac: done in "
	if failed || !strings.HasPrefix(result, header) ||
		!strings.HasSuffix(result, "(ev resume "+child[:12]+")\n\nanswer: hello") {
		t.Fatalf("result = %q, failed %v", result, failed)
	}
	mu.Lock()
	if len(activity) == 0 || !strings.HasPrefix(activity[0], "subagent on mac (") {
		t.Fatalf("activity = %q", activity)
	}
	mu.Unlock()
	// the same call again creates nothing and submits nothing new.
	again, failed := w.run(t, call, request)
	if failed || again != result {
		t.Fatalf("second result = %q, failed %v", again, failed)
	}
	infos, err := w.local("x").List(t.Context())
	if err != nil || len(infos) != 1 || infos[0].ID != child {
		t.Fatalf("sessions = %+v, %v", infos, err)
	}
	parent := infos[0].Parent
	if parent == nil || parent.Session != call.Session || parent.Call != call.ID ||
		parent.Machine != "mac" {
		t.Fatalf("parent = %+v", parent)
	}
	if n := count(events(t, w.local("x"), child), event.TypeInput); n != 1 {
		t.Fatalf("inputs = %d", n)
	}
}

func TestLongAnswersKeepHeadAndTail(t *testing.T) {
	w := newWorld(t)
	result, failed := w.run(t, newCall(t, "c"), tool.SubagentRequest{Task: "big"})
	_, body, _ := strings.Cut(result, "\n\n")
	if failed || len(body) > maxAnswer || !strings.HasPrefix(body, "aaa") ||
		!strings.HasSuffix(body, "bbb") || !strings.Contains(body, "bytes omitted") {
		t.Fatalf("body of %d bytes, failed %v: %.80q", len(body), failed, body)
	}
}

func TestFailedTurn(t *testing.T) {
	w := newWorld(t)
	result, failed := w.run(t, newCall(t, "c"), tool.SubagentRequest{Task: "fail"})
	if !failed || !strings.Contains(result, " on mac: failed: ") ||
		!strings.Contains(result, "model exploded") {
		t.Fatalf("result = %q, failed %v", result, failed)
	}
}

func TestResultFactsNameTheChild(t *testing.T) {
	w := newWorld(t)
	for _, c := range []struct{ task, machine, status string }{
		{"hello", "", event.Done},
		{"fail", "", event.Failed},
		{"remote", "xps", event.Done},
	} {
		call := newCall(t, "c")
		r := w.result(t, call, tool.SubagentRequest{Task: c.task, Machine: c.machine})
		want := event.SubagentFacts{
			Child:   event.ChildID(call.Session, call.ID),
			Machine: cmp.Or(c.machine, "mac"),
			Status:  c.status,
		}
		if r.Facts == nil || r.Facts.Subagent == nil || *r.Facts.Subagent != want {
			t.Fatalf("%s: facts = %+v, want %+v", c.task, r.Facts, want)
		}
	}
}

func TestOtherMachine(t *testing.T) {
	w := newWorld(t)
	for _, name := range []string{"XPS", "xps.tail.ts.net"} {
		call := newCall(t, "c")
		call.Env = []string{"SECRET=1"}
		result, failed := w.run(t, call, tool.SubagentRequest{Task: "remote", Machine: name})
		child := event.ChildID(call.Session, call.ID)
		if failed || !strings.HasPrefix(result, "subagent "+child[:12]+" on xps: done in ") ||
			!strings.HasSuffix(result, "answer: remote") {
			t.Fatalf("result = %q, failed %v", result, failed)
		}
		infos, err := w.xps(t, "x").List(t.Context())
		if err != nil {
			t.Fatal(err)
		}
		found := false
		for _, info := range infos {
			if info.ID == child {
				found = info.Parent != nil && info.Parent.Machine == "mac" &&
					info.Parent.Session == call.Session
			}
		}
		if !found {
			t.Fatalf("no child of %s with parent machine mac in %+v", call.Session, infos)
		}
	}
	// naming this machine stays here.
	call := newCall(t, "c")
	if result, failed := w.run(t, call, tool.SubagentRequest{Task: "t", Machine: "Mac"}); failed ||
		!strings.Contains(result, " on mac: done") {
		t.Fatalf("result = %q", result)
	}
}

func TestPlacementErrors(t *testing.T) {
	w := newWorld(t)
	cases := []struct {
		request tool.SubagentRequest
		want    string
	}{
		{
			tool.SubagentRequest{Task: "t", Machine: "foo"},
			`no machine "foo"; the machines tool lists them`,
		},
		{
			tool.SubagentRequest{Task: "t", Machine: "pixel"},
			"pixel runs no ev server of this version",
		},
		{
			tool.SubagentRequest{Task: "t", Machine: "xps", Cwd: "src"},
			"cwd must be an absolute path on xps",
		},
	}
	for _, c := range cases {
		result, failed := w.run(t, newCall(t, "c"), c.request)
		if !failed || result != c.want {
			t.Errorf("%+v = %q, failed %v", c.request, result, failed)
		}
	}
}

func TestMachines(t *testing.T) {
	w := newWorld(t)
	text, err := w.runner.Machines(t.Context(), newCall(t, "c"))
	if err != nil {
		t.Fatal(err)
	}
	want := "mac (this machine)\n" +
		"  darwin/arm64, 8 CPUs, load 1.2, 16.0 GiB memory, 0 running sessions, dir /Users/c\n" +
		"old\n  offline\n" +
		"pixel\n  android, no ev server of this version\n" +
		"xps\n  linux/amd64, 16 CPUs, load 0.4, 23.0 GiB free, 1 running session, dir /home/c\n"
	if text != want {
		t.Fatalf("machines =\n%s\nwant\n%s", text, want)
	}
}

func TestInterrupt(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "c")
	ctx, cancel := context.WithCancel(t.Context())
	type outcome struct {
		text   string
		failed bool
	}
	done := make(chan outcome, 1)
	go func() {
		r := w.runner.Run(ctx, call, tool.SubagentRequest{Task: "block"})
		done <- outcome{r.Text, r.Failed}
	}()
	w.waitStarted(t, "block")
	cancel()
	select {
	case o := <-done:
		if !o.failed || !strings.Contains(o.text, " on mac: interrupted") {
			t.Fatalf("result = %q, failed %v", o.text, o.failed)
		}
	case <-time.After(interruptWait + time.Second):
		t.Fatal("the interrupted call did not end in time")
	}
	child := event.ChildID(call.Session, call.ID)
	all := events(t, w.local("x"), child)
	if end := all[len(all)-1]; end.Type != event.TypeTurnEnd ||
		end.TurnEnd.Status != event.Interrupted {
		t.Fatalf("last child event = %+v", end)
	}
}

func TestInterruptLeavesAUserControlledChild(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "c")
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan string, 1)
	go func() {
		done <- w.runner.Run(ctx, call, tool.SubagentRequest{Task: "block"}).Text
	}()
	w.waitStarted(t, "block")
	child := event.ChildID(call.Session, call.ID)
	if err := w.local("user").Claim(t.Context(), child); err != nil {
		t.Fatal(err)
	}
	cancel()
	if got, want := <-done, "the user controls subagent "+child[:12]+"; it keeps running"; got != want {
		t.Fatalf("result = %q, want %q", got, want)
	}
}

func TestApprovalRelay(t *testing.T) {
	defer func(old time.Duration) { decideRetry = old }(decideRetry)
	decideRetry = 10 * time.Millisecond
	// on xps, decisions that fail are sent again; the user is asked once.
	for _, test := range []struct {
		machine string
		approve bool
	}{{"mac", true}, {"xps", true}, {"xps", false}} {
		approve := test.approve
		w := newWorld(t)
		w.decideFails.Store(3)
		call := newCall(t, "c")
		call.Permissions = event.Ask
		var effects []string
		call.Approve = func(_ context.Context, effect string) (bool, error) {
			effects = append(effects, effect)
			return approve, nil
		}
		result, failed := w.run(t, call, tool.SubagentRequest{Task: "shell", Machine: test.machine})
		child := event.ChildID(call.Session, call.ID)
		prefix := "subagent on " + test.machine + " " + event.Short(child) + ": run echo hi in "
		if len(effects) != 1 || !strings.HasPrefix(effects[0], prefix) {
			t.Fatalf("effects = %q", effects)
		}
		want := `"output":"hi`
		if !approve {
			want = "after: the user denied this action"
		}
		if failed || !strings.Contains(result, want) {
			t.Fatalf("%+v: result = %q, failed %v", test, result, failed)
		}
	}
}

func TestUnreachable(t *testing.T) {
	defer func(old time.Duration) { silenceLimit = old }(silenceLimit)
	silenceLimit = 500 * time.Millisecond
	w := newWorld(t)
	call := newCall(t, "c")
	done := make(chan string, 1)
	go func() {
		text, _ := w.run(t, call, tool.SubagentRequest{Task: "block", Machine: "xps"})
		done <- text
	}()
	w.waitStarted(t, "block")
	// freeze once the runner follows the child, after its task was given.
	for w.streams.Load() == 0 {
		time.Sleep(10 * time.Millisecond)
	}
	w.frozen.Store(true)
	w.remote.CloseClientConnections()
	child := event.ChildID(call.Session, call.ID)
	want := "subagent " + child[:12] + " on xps unreachable for 1s; it may still run. " +
		"Call subagent with session=" + child + " and machine=xps to wait again."
	if got := <-done; got != want {
		t.Fatalf("result = %q, want %q", got, want)
	}
}

func TestCallLimit(t *testing.T) {
	defer func(old time.Duration) { callLimit = old }(callLimit)
	callLimit = 300 * time.Millisecond
	w := newWorld(t)
	call := newCall(t, "c")
	result, failed := w.run(t, call, tool.SubagentRequest{Task: "block"})
	child := event.ChildID(call.Session, call.ID)
	want := "subagent " + child[:12] + " on mac still running after 0s. " +
		"Call subagent with session=" + child + " to wait again."
	if !failed || result != want {
		t.Fatalf("result = %q, want %q", result, want)
	}
}

func TestWaitAgain(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "call_1")
	first, _ := w.run(t, call, tool.SubagentRequest{Task: "hello"})
	child := event.ChildID(call.Session, call.ID)
	call.ID = "call_2"
	result, failed := w.run(t, call, tool.SubagentRequest{Session: child})
	if failed || result != first {
		t.Fatalf("result = %q, want %q", result, first)
	}
	// the short id that results show works too.
	if result, failed := w.run(t, call, tool.SubagentRequest{Session: child[:12]}); failed ||
		result != first {
		t.Fatalf("short id: %q", result)
	}
	if result, failed := w.run(t, call, tool.SubagentRequest{Session: "ffff"}); !failed ||
		!strings.HasPrefix(result, "no subagent ffff of this session on ") {
		t.Fatalf("unknown short id: %q", result)
	}
	// another session's child and a top-level session are refused.
	other := newCall(t, "call_1")
	if result, failed := w.run(t, other, tool.SubagentRequest{Session: child}); !failed ||
		result != child+" is not a subagent of this session" {
		t.Fatalf("other parent: %q", result)
	}
	top := event.NewID()
	if _, err := w.local("x").Create(t.Context(), server.CreateRequest{ID: top}); err != nil {
		t.Fatal(err)
	}
	if result, _ := w.run(
		t,
		call,
		tool.SubagentRequest{Session: top},
	); result != top+" is not a subagent of this session" {
		t.Fatalf("top-level: %q", result)
	}
	if n := count(events(t, w.local("x"), child), event.TypeInput); n != 1 {
		t.Fatalf("inputs = %d", n)
	}
}

func TestWaitAgainOnARunningChild(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "c")
	ctx, cancel := context.WithCancel(t.Context())
	defer cancel()
	go w.runner.Run(ctx, call, tool.SubagentRequest{Task: "block", Machine: "xps"})
	w.waitStarted(t, "block")
	child := event.ChildID(call.Session, call.ID)
	again := call
	again.ID = "c2"
	againCtx, stop := context.WithCancel(t.Context())
	done := make(chan string, 1)
	go func() {
		done <- w.runner.Run(
			againCtx,
			again,
			tool.SubagentRequest{Session: child, Machine: "xps"},
		).Text
	}()
	// the second wait follows the child before the first call interrupts.
	for w.streams.Load() < 2 {
		time.Sleep(10 * time.Millisecond)
	}
	cancel()
	result := <-done
	stop()
	if !strings.HasPrefix(result, "subagent "+child[:12]+" on xps: interrupted") {
		t.Fatalf("result = %q", result)
	}
}

func TestRefusedCursorFollowsAgainFromTheStart(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "c")
	ctx, cancel := context.WithCancel(t.Context())
	done := make(chan string, 1)
	go func() {
		done <- w.runner.Run(ctx, call, tool.SubagentRequest{Task: "block", Machine: "xps"}).Text
	}()
	w.waitStarted(t, "block")
	for w.streams.Load() == 0 {
		time.Sleep(10 * time.Millisecond)
	}
	time.Sleep(200 * time.Millisecond)
	w.cursor.Store(true)
	w.remote.CloseClientConnections()
	for w.cursor.Load() {
		time.Sleep(10 * time.Millisecond)
	}
	cancel()
	child := event.ChildID(call.Session, call.ID)
	want := "subagent " + child[:12] + " on xps: interrupted (ev resume " + child[:12] + ")"
	if got := <-done; got != want {
		t.Fatalf("result = %q, want %q", got, want)
	}
}

// a user who takes control of the child answers its approvals: the parent
// stops asking at once, before any decision.
func TestTakingControlWithdrawsTheRelay(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "c")
	call.Permissions = event.Ask
	asked, withdrawn := make(chan struct{}), make(chan struct{})
	call.Approve = func(ctx context.Context, _ string) (bool, error) {
		close(asked)
		<-ctx.Done()
		close(withdrawn)
		return false, ctx.Err()
	}
	done := make(chan string, 1)
	go func() {
		text, _ := w.run(t, call, tool.SubagentRequest{Task: "shell"})
		done <- text
	}()
	<-asked
	child := event.ChildID(call.Session, call.ID)
	user := w.local("user")
	if err := user.Claim(t.Context(), child); err != nil {
		t.Fatal(err)
	}
	select {
	case <-withdrawn:
	case <-time.After(5 * time.Second):
		t.Fatal("the parent still asks after the user took control")
	}
	var approval string
	for _, e := range events(t, user, child) {
		if e.Type == event.TypeApproval {
			approval = e.Approval.ID
		}
	}
	err := user.Decide(t.Context(), child, event.Decision{Approval: approval, Approved: true})
	if err != nil {
		t.Fatal(err)
	}
	if result := <-done; !strings.Contains(result, `"output":"hi`) {
		t.Fatalf("result = %q", result)
	}
}

// a call id that a provider reuses for another task does not return the
// first task's answer as this one's.
func TestReusedCallIDWithAnotherTask(t *testing.T) {
	w := newWorld(t)
	call := newCall(t, "c")
	if _, failed := w.run(t, call, tool.SubagentRequest{Task: "hello"}); failed {
		t.Fatal("first call failed")
	}
	result, failed := w.run(t, call, tool.SubagentRequest{Task: "something else"})
	if !failed || !strings.Contains(result, "already ran another task for call c") {
		t.Fatalf("result = %q, failed %v", result, failed)
	}
}

// the status row counts the calls of a session that wait at once.
func TestStatusCountsWaitingCalls(t *testing.T) {
	defer func(old time.Duration) { statusEvery = old }(statusEvery)
	statusEvery = 20 * time.Millisecond
	w := newWorld(t)
	ctx, cancel := context.WithCancel(t.Context())
	// both calls end before the test does: their status rows read
	// statusEvery, which the deferred restore writes, and they use the
	// world that the cleanups close.
	var calls sync.WaitGroup
	defer calls.Wait()
	defer cancel()
	rows := make(chan string, 256)
	session := event.NewID()
	for _, id := range []string{"a", "b"} {
		call := newCall(t, id)
		call.Session = session
		call.Activity = func(text string) {
			select {
			case rows <- text:
			default:
			}
		}
		calls.Go(func() { w.runner.Run(ctx, call, tool.SubagentRequest{Task: "block"}) })
	}
	deadline := time.After(10 * time.Second)
	for {
		select {
		case row := <-rows:
			if row == "subagents (2)" {
				return
			}
		case <-deadline:
			t.Fatal("no row counts two waiting calls")
		}
	}
}

// failDecision fails a decision as a server or proxy may: a JSON refusal
// that clears later, a bare proxy error, or a dropped connection.
func failDecision(rw http.ResponseWriter, n int32) {
	switch n % 3 {
	case 2:
		rw.WriteHeader(http.StatusUnauthorized)
		_ = json.NewEncoder(rw).Encode(server.ErrorBody{
			Error: "cannot tell who is calling", Code: server.CodeUnauthorized,
		})
	case 1:
		rw.WriteHeader(http.StatusBadGateway)
	default:
		panic(http.ErrAbortHandler)
	}
}
