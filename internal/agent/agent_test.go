package agent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"
	"unicode/utf8"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

// scripted answers requests in order with fixed responses or errors.
type scripted struct {
	answers  []func(llm.Request) (llm.Response, error)
	requests []llm.Request
}

func (s *scripted) Model() string { return "scripted" }

func (s *scripted) Complete(_ context.Context, r llm.Request, _ llm.Stream) (llm.Response, error) {
	s.requests = append(s.requests, r)
	if len(s.answers) == 0 {
		return llm.Response{}, errors.New("no answer left")
	}
	next := s.answers[0]
	s.answers = s.answers[1:]
	return next(r)
}

func text(t string) func(llm.Request) (llm.Response, error) {
	return func(llm.Request) (llm.Response, error) {
		return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: t}}, nil
	}
}

func fail(err error) func(llm.Request) (llm.Response, error) {
	return func(llm.Request) (llm.Response, error) { return llm.Response{}, err }
}

// host keeps the conversation in memory.
type host struct {
	messages []llm.Message
	records  []event.Message
	summary  string
	compacts []event.Compact
	attempts []event.CompactAttempt
}

func (h *host) Text(string)                 {}
func (h *host) Thinking()                   {}
func (h *host) Activity(string)             {}
func (h *host) Steer() (bool, error)        { return false, nil }
func (h *host) PendingSteer() bool          { return false }
func (h *host) Conversation() []llm.Message { return h.messages }

func (h *host) Record(
	m event.Message,
) error {
	h.messages = append(h.messages, m.Message)
	h.records = append(h.records, m)
	return nil
}

func (h *host) Approve(context.Context, llm.ToolCall, string) (bool, error) { return true, nil }

func (h *host) CompactionAttempt(a event.CompactAttempt) error {
	h.attempts = append(h.attempts, a)
	return nil
}

func (h *host) Compacted(compact event.Compact, keep int) error {
	h.summary = compact.Summary
	h.compacts = append(h.compacts, compact)
	h.messages = append(
		[]llm.Message{{Role: llm.Assistant, Text: compact.Summary, Replay: compact.Replay}},
		h.messages[len(h.messages)-keep:]...)
	return nil
}

func loop(provider llm.Provider) *Loop {
	shells := shell.New(os.Environ())
	return &Loop{Provider: provider, Tools: tool.New(os.TempDir(), shells, nil)}
}

func TestEmptyResponsesEndTheTurn(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		text(""), text(""), text(""),
	}}
	_, err := loop(provider).Run(t.Context(), &host{})
	if !errors.Is(err, ErrEmptyResponse) {
		t.Fatalf("err = %v", err)
	}
}

type activityHost struct {
	host
	activities []string
}

func (h *activityHost) Activity(activity string) {
	h.activities = append(h.activities, activity)
}

func TestContextLimitCompactsAndRetries(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		fail(llm.ErrContextLimit),
		text("the summary"),
		text("answer"),
	}}
	h := &activityHost{host: host{messages: []llm.Message{
		{Role: llm.User, Text: strings.Repeat("old ", 1000)},
		{Role: llm.Assistant, Text: strings.Repeat("answer ", 600)},
		{Role: llm.User, Text: "question"},
	}}}
	l := loop(provider)
	// leave the estimated request below the proactive threshold so the
	// provider rejection, not catalog size, triggers this compaction.
	l.Window = estimate(l.request(h), nil)*100/(75*compactPercent/100) + 4
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	if h.summary != "the summary" || h.messages[len(h.messages)-1].Text != "answer" {
		t.Fatalf("summary %q, messages %+v", h.summary, h.messages)
	}
	if retried := provider.requests[2].Messages; retried[0].Text != "the summary" {
		t.Fatalf("retried request starts with %+v", retried[0])
	}
	if want := []string{
		"waiting for scripted",
		"compacting",
		"waiting for scripted",
	}; !slices.Equal(
		h.activities,
		want,
	) {
		t.Fatalf("activity transitions = %q, want %q", h.activities, want)
	}
	c := h.compacts[0]
	if c.Call == nil || c.BeforeTokens <= c.AfterTokens || c.AfterTokens == 0 {
		t.Fatalf("compaction = %+v", c)
	}
}

func TestRecordsTimeTheirCallsAndRuns(t *testing.T) {
	usage := llm.Usage{InputTokens: 100, OutputTokens: 7, CachedInputTokens: 60, ReasoningTokens: 3}
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(r llm.Request) (llm.Response, error) {
			response, err := calls(tool.MachinesTool)(r)
			response.Usage = usage
			response.Stats = llm.Stats{FirstOutput: time.Millisecond, Retries: 1}
			time.Sleep(5 * time.Millisecond)
			return response, err
		},
		text("done"),
	}}
	l := withFakes(provider, fakeSubagents{machines: func(context.Context) string {
		time.Sleep(5 * time.Millisecond)
		return "xps"
	}})
	h := &host{}
	before := time.Now()
	total, err := l.Run(t.Context(), h)
	if err != nil {
		t.Fatal(err)
	}
	if total != usage {
		t.Errorf("turn usage = %+v", total)
	}
	call, run := h.records[0].Call, h.records[1].Run
	if call == nil || call.Usage != usage || call.Retries != 1 || call.FirstOutputMS != 1 ||
		call.DurationMS < 5 || call.Start.Before(before) {
		t.Fatalf("model call = %+v", call)
	}
	if run == nil || run.DurationMS < 5 || run.Start.Before(call.Start) {
		t.Fatalf("run = %+v", run)
	}
	if h.records[2].Call == nil {
		t.Fatalf("the answer has no call")
	}
}

func TestKeepNeverStartsWithAToolResult(t *testing.T) {
	messages := []llm.Message{
		{Role: llm.User, Text: "a"},
		{Role: llm.Assistant, ToolCalls: []llm.ToolCall{{ID: "c"}}},
		{Role: llm.Tool, ToolCallID: "c", Text: strings.Repeat("x", 4000)},
	}
	keep := keepFrom(messages, 10, nil)
	if first := messages[len(messages)-keep]; first.Role == llm.Tool {
		t.Fatalf("kept messages start with a tool result: keep %d", keep)
	}
}

// fakeSubagents answers the subagent and machines tools of a real tool
// set.
type fakeSubagents struct {
	result   *tool.Result
	run      func(ctx context.Context, call tool.Call) string
	machines func(ctx context.Context) string
}

func (f fakeSubagents) Run(
	ctx context.Context,
	call tool.Call,
	_ tool.SubagentRequest,
) tool.Result {
	if f.result != nil {
		return *f.result
	}
	return tool.Result{Text: f.run(ctx, call)}
}

func (f fakeSubagents) Machines(ctx context.Context, _ tool.Call) (string, error) {
	return f.machines(ctx), nil
}

func withFakes(provider llm.Provider, fake fakeSubagents) *Loop {
	l := loop(provider)
	l.Tools = tool.New(os.TempDir(), shell.New(os.Environ()), fake)
	return l
}

// args are valid arguments of the fake tools.
var args = map[string]json.RawMessage{
	tool.SubagentTool: json.RawMessage(`{"task":"t"}`),
	tool.MachinesTool: json.RawMessage(`{}`),
	tool.PlanTool: json.RawMessage(
		`{"title":"t","steps":[{"text":"a","status":"in_progress"}]}`),
}

// calls answers with one tool call per name, ids c0, c1, ...
func calls(names ...string) func(llm.Request) (llm.Response, error) {
	return func(llm.Request) (llm.Response, error) {
		message := llm.Message{Role: llm.Assistant}
		for i, name := range names {
			message.ToolCalls = append(
				message.ToolCalls,
				llm.ToolCall{ID: fmt.Sprint("c", i), Name: name, Arguments: args[name]},
			)
		}
		return llm.Response{Message: message}, nil
	}
}

// results returns the tool results recorded in h, as "id:text".
func results(h *host) []string {
	var out []string
	for _, r := range h.records {
		if r.Role == llm.Tool {
			out = append(out, r.ToolCallID+":"+r.Text)
		}
	}
	return out
}

func TestSubagentCallsRunConcurrentlyAndRecordInOrder(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.SubagentTool, tool.SubagentTool, tool.SubagentTool), text("done"),
	}}
	// all three start before any ends, and each waits for the next one to
	// end, so the record order cannot follow completion.
	var started sync.WaitGroup
	started.Add(3)
	ended := []chan struct{}{make(chan struct{}), make(chan struct{}), make(chan struct{})}
	l := withFakes(provider, fakeSubagents{run: func(_ context.Context, call tool.Call) string {
		n := int(call.ID[1] - '0')
		started.Done()
		started.Wait()
		if n < 2 {
			<-ended[n+1]
		}
		close(ended[n])
		return "ok"
	}})
	h := &host{}
	done := make(chan error, 1)
	go func() { _, err := l.Run(t.Context(), h); done <- err }()
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("the subagent calls did not run concurrently")
	}
	if got, want := results(h), []string{"c0:ok", "c1:ok", "c2:ok"}; !slices.Equal(got, want) {
		t.Fatalf("results = %q, want %q", got, want)
	}
}

func TestEleventhSubagentCallFailsAtOnce(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(slices.Repeat([]string{tool.SubagentTool}, 11)...), text("done"),
	}}
	var ran sync.Map
	l := withFakes(provider, fakeSubagents{run: func(_ context.Context, call tool.Call) string {
		ran.Store(call.ID, true)
		return "ok"
	}})
	h := &host{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	want := []string{
		"c0:ok", "c1:ok", "c2:ok", "c3:ok", "c4:ok", "c5:ok",
		"c6:ok", "c7:ok", "c8:ok", "c9:ok", "c10:" + tooManySubagents + planReminder,
	}
	if got := results(h); !slices.Equal(got, want) {
		t.Fatalf("results = %q, want %q", got, want)
	}
	if eleventh := h.records[11]; !eleventh.Failed {
		t.Fatalf("eleventh result not failed: %+v", eleventh)
	}
	if _, ok := ran.Load("c10"); ok {
		t.Fatal("the eleventh subagent call ran")
	}
}

func TestShellCallSplitsSubagentBatches(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.SubagentTool, tool.MachinesTool, tool.SubagentTool), text("done"),
	}}
	var mu sync.Mutex
	var log []string
	note := func(s string) {
		mu.Lock()
		defer mu.Unlock()
		log = append(log, s)
	}
	l := withFakes(provider, fakeSubagents{
		run: func(_ context.Context, call tool.Call) string {
			note("start " + call.ID)
			time.Sleep(50 * time.Millisecond)
			note("end " + call.ID)
			return "ok"
		},
		machines: func(ctx context.Context) string {
			note("machines " + tool.CallFrom(ctx).ID)
			return "ok"
		},
	})
	if _, err := l.Run(t.Context(), &host{}); err != nil {
		t.Fatal(err)
	}
	want := []string{"start c0", "end c0", "machines c1", "start c2", "end c2"}
	if !slices.Equal(log, want) {
		t.Fatalf("log = %q, want %q", log, want)
	}
}

// approvals records the calls the host was asked to approve.
type approvals struct {
	host
	mu    sync.Mutex
	asked []string
}

func (a *approvals) Approve(_ context.Context, call llm.ToolCall, effect string) (bool, error) {
	a.mu.Lock()
	defer a.mu.Unlock()
	a.asked = append(a.asked, call.ID+":"+effect)
	return true, nil
}

func TestToolCallContextCarriesTheCall(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.SubagentTool), text("done"),
	}}
	var got tool.Call
	l := withFakes(provider, fakeSubagents{run: func(ctx context.Context, call tool.Call) string {
		got = call
		if _, err := got.Approve(ctx, "start a task"); err != nil {
			return err.Error()
		}
		return "ok"
	}})
	h := &approvals{}
	ctx := tool.WithCall(t.Context(), tool.Call{Session: "s1", Dir: "/work"})
	if _, err := l.Run(ctx, h); err != nil {
		t.Fatal(err)
	}
	if got.ID != "c0" || got.Session != "s1" || got.Dir != "/work" {
		t.Fatalf("call = %+v", got)
	}
	if want := []string{"c0:start a task"}; !slices.Equal(h.asked, want) {
		t.Fatalf("asked = %q, want %q", h.asked, want)
	}
}

func TestInterruptedBatchRecordsArrivedResults(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.SubagentTool, tool.SubagentTool),
	}}
	ctx, cancel := context.WithCancel(t.Context())
	var started sync.WaitGroup
	started.Add(2)
	l := withFakes(provider, fakeSubagents{run: func(ctx context.Context, _ tool.Call) string {
		started.Done()
		<-ctx.Done()
		return "stopped"
	}})
	go func() {
		started.Wait()
		cancel()
	}()
	h := &host{}
	if _, err := l.Run(ctx, h); !errors.Is(err, context.Canceled) {
		t.Fatalf("err = %v", err)
	}
	if got, want := results(h), []string{"c0:stopped", "c1:stopped"}; !slices.Equal(got, want) {
		t.Fatalf("results = %q, want %q", got, want)
	}
}

// a panic in a parallel call fails that call; it does not take the server
// down, since only the loop goroutine recovers panics.
func TestPanicInAParallelCallFailsTheCall(t *testing.T) {
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.SubagentTool, tool.SubagentTool), text("done"),
	}}
	l := withFakes(
		provider,
		fakeSubagents{run: func(context.Context, tool.Call) string { panic("boom") }},
	)
	h := &host{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	got := results(h)
	if len(got) != 2 || !strings.Contains(got[0], "boom") || !strings.Contains(got[1], "boom") {
		t.Fatalf("results = %q", got)
	}
}

// cut transcripts stay valid UTF-8, since they go to the model as text.
func TestTranscriptCutsAtRuneBoundaries(t *testing.T) {
	long := "x" + strings.Repeat("é", maxTranscript)
	text := transcript(
		[]llm.Message{{Role: llm.User, Text: long}, {Role: llm.User, Text: "xx" + long}},
	)
	if !utf8.ValidString(text) || len(text) > maxTranscript+64 {
		t.Fatalf("transcript of %d bytes, valid %v", len(text), utf8.ValidString(text))
	}
}

// a summary never keeps memory, which the session shows again fresh.
func TestTranscriptLeavesMemoryOut(t *testing.T) {
	text := transcript([]llm.Message{
		{Role: llm.User, Text: event.MemoryHeader + " Notes kept from earlier work."},
		{Role: llm.User, Text: "fix it"},
	})
	if strings.Contains(text, "Notes kept") || !strings.Contains(text, "fix it") {
		t.Fatalf("transcript = %q", text)
	}
}

// TestALongTurnWithoutAPlanIsRemindedOnce appends the reminder to the
// result that reaches the threshold, and to no other.
func TestALongTurnWithoutAPlanIsRemindedOnce(t *testing.T) {
	names := slices.Repeat([]string{tool.MachinesTool}, 6)
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(names...), calls(tool.MachinesTool, tool.MachinesTool), calls(names...),
		text("done"),
	}}
	h := &host{}
	if _, err := withFakes(provider, idle).Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	var reminded []int
	for i, r := range results(h) {
		if strings.Contains(r, "call plan") {
			reminded = append(reminded, i)
		}
	}
	if !slices.Equal(reminded, []int{7}) {
		t.Fatalf("reminded results %v of %q", reminded, results(h))
	}
}

func TestAPlannedSessionIsNotReminded(t *testing.T) {
	names := append([]string{tool.PlanTool}, slices.Repeat([]string{tool.MachinesTool}, 9)...)
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(names...), text("done"),
	}}
	h := &host{}
	if _, err := withFakes(provider, idle).Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	for _, r := range results(h) {
		if strings.Contains(r, "call plan") {
			t.Fatalf("reminded: %q", r)
		}
	}
}

// idle is a subagent runner whose machines tool lists none.
var idle = fakeSubagents{machines: func(context.Context) string { return "none" }}

func TestTurnUsageIncludesCompaction(t *testing.T) {
	for _, forced := range []bool{false, true} {
		t.Run(fmt.Sprintf("forced=%v", forced), func(t *testing.T) {
			answer := func(message string, input, output int64) func(llm.Request) (llm.Response, error) {
				return func(llm.Request) (llm.Response, error) {
					return llm.Response{
						Message: llm.Message{Role: llm.Assistant, Text: message},
						Usage:   llm.Usage{InputTokens: input, OutputTokens: output},
					}, nil
				}
			}
			provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
				answer("summary", 100, 20), answer("done", 30, 5),
			}}
			l := loop(provider)
			l.Window = 100000
			if forced {
				provider.answers = append([]func(llm.Request) (llm.Response, error){
					fail(llm.ErrContextLimit),
				}, provider.answers...)
			} else {
				l.Instructions = strings.Repeat("x", 300000)
			}
			h := &host{messages: []llm.Message{
				{Role: llm.User, Text: strings.Repeat("old ", 10000)},
				{Role: llm.Assistant, Text: strings.Repeat("recent ", 3000)},
				{Role: llm.User, Text: "question"},
			}}
			usage, err := l.Run(t.Context(), h)
			if err != nil {
				t.Fatal(err)
			}
			if want := (llm.Usage{InputTokens: 130, OutputTokens: 25}); usage != want {
				t.Fatalf("usage = %+v, want %+v", usage, want)
			}
		})
	}
}

// TestImagesCountTowardCompaction checks that an image weighs on the
// estimate as the model bills it, and that a summary names it.
func TestImagesCountTowardCompaction(t *testing.T) {
	for _, c := range []struct{ w, h, want int }{
		{256, 256, 255}, {2048, 1152, 1105}, {4096, 4096, 765}, {0, 0, 255},
	} {
		if got := imageTokens(c.w, c.h); got != c.want {
			t.Errorf("imageTokens(%d, %d) = %d, want %d", c.w, c.h, got, c.want)
		}
	}
	shot := llm.Message{Role: llm.User, Text: "see", Attachments: []llm.Attachment{
		{Name: "Screenshot 1", Width: 2048, Height: 1152},
	}}
	if got := estimate(llm.Request{Messages: []llm.Message{shot}}, nil); got < 1105 {
		t.Fatalf("estimate = %d, want the image's 1105 tokens or more", got)
	}
	if text := transcript(
		[]llm.Message{shot},
	); !strings.Contains(
		text,
		"[image Screenshot 1, 2048x1152]",
	) {
		t.Fatalf("transcript = %q", text)
	}
}

func TestToolAttachmentsReachConversationAndNextRequest(t *testing.T) {
	attachments := []llm.Attachment{
		{Ref: "image-ref", Mime: "image/png", Size: 3, Width: 1, Height: 1},
	}
	provider := &scripted{answers: []func(llm.Request) (llm.Response, error){
		calls(tool.SubagentTool), text("done"),
	}}
	l := withFakes(
		provider,
		fakeSubagents{result: &tool.Result{Text: "screenshot", Attachments: attachments}},
	)
	h := &host{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	for name, message := range map[string]llm.Message{
		"record":       h.records[1].Message,
		"conversation": h.Conversation()[1],
		"next request": provider.requests[1].Messages[1],
	} {
		if message.Role != llm.Tool || message.ToolCallID != "c0" || message.Text != "screenshot" ||
			!slices.Equal(message.Attachments, attachments) {
			t.Errorf("%s = %+v, want tool result with attachments %+v", name, message, attachments)
		}
	}
}
