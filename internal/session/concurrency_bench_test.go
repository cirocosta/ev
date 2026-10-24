package session

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// BenchmarkSessionConcurrency includes real session locking, journaling, folding,
// and publication. Model responses are deterministic; setup and cleanup are untimed.
// ns/op measures all turns; batch-ns/session measures assistant calls through the
// next model request, excluding input/turn-end sync and provider network latency.
func BenchmarkSessionConcurrency(b *testing.B) {
	for _, name := range []string{"late_stragglers", "independent_waits", "mixed_polls", "same_process_polls", "small_distinct_files", "large_distinct_files", "late_page_files"} {
		b.Run(name, func(b *testing.B) {
			dir := b.TempDir()
			prepareConcurrencyFiles(b, dir, name)
			for _, sessions := range []int{1, 10} {
				b.Run(fmt.Sprintf("sessions_%d", sessions), func(b *testing.B) {
					benchmarkSessionConcurrency(b, dir, name, sessions)
				})
			}
		})
	}
}

type concurrencyProvider struct {
	calls   []llm.ToolCall
	started time.Time
	elapsed time.Duration
	checked bool
}

func (*concurrencyProvider) Model() string { return "concurrency-fixture" }

func (p *concurrencyProvider) Complete(
	_ context.Context,
	r llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	if p.started.IsZero() {
		p.started = time.Now()
		return llm.Response{Message: llm.Message{Role: llm.Assistant, ToolCalls: p.calls}}, nil
	}
	p.elapsed = time.Since(p.started)
	if err := p.checkResults(r.Messages); err != nil {
		return llm.Response{}, err
	}
	p.checked = true
	return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: "done"}}, nil
}

func (p *concurrencyProvider) checkResults(messages []llm.Message) error {
	index := 0
	for _, message := range messages {
		if message.Role != llm.Tool {
			continue
		}
		if index >= len(p.calls) || message.ToolCallID != p.calls[index].ID {
			return fmt.Errorf("tool result %d has unexpected call ID %q", index, message.ToolCallID)
		}
		index++
	}
	if index != len(p.calls) {
		return fmt.Errorf("received %d tool results, want %d", index, len(p.calls))
	}
	return nil
}

type concurrencyMachines struct{ name string }

func (m concurrencyMachines) Machines(ctx context.Context, call tool.Call) (string, error) {
	index, err := strconv.Atoi(call.ID)
	if err != nil {
		return "", err
	}
	delay := 20 * time.Millisecond
	if m.name == "late_stragglers" {
		delay = 2 * time.Millisecond
		if index == 0 || index == 8 {
			delay = 60 * time.Millisecond
		}
	}
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-timer.C:
		return call.ID, nil
	case <-ctx.Done():
		return "", ctx.Err()
	}
}

func (concurrencyMachines) Observe(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{Failed: true, Text: "unexpected subagent observation"}
}

func (concurrencyMachines) Stop(context.Context, tool.Call, tool.SubagentRequest) tool.Result {
	return tool.Result{Failed: true, Text: "unexpected subagent stop"}
}

func prepareConcurrencyFiles(b *testing.B, dir, name string) {
	b.Helper()
	content := strings.Repeat("a small UTF-8 line\n", 100)
	if name == "large_distinct_files" || name == "late_page_files" {
		content = strings.Repeat("UTF-8: \u00e9\u754c\n", (2<<20)/len("UTF-8: \u00e9\u754c\n"))
	}
	for i := range 16 {
		if err := os.WriteFile(
			filepath.Join(dir, fmt.Sprintf("input-%d.txt", i)),
			[]byte(content),
			0o600,
		); err != nil {
			b.Fatal(err)
		}
	}
}

func benchmarkSessionConcurrency(b *testing.B, dir, name string, count int) {
	b.Helper()
	b.ReportAllocs()
	var elapsed time.Duration
	var turns int
	for b.Loop() {
		b.StopTimer()
		fixture := newConcurrencyFixture(b, dir, name, count)
		b.StartTimer()
		fixture.run(b)
		b.StopTimer()
		elapsed += fixture.check(b)
		turns += count
		fixture.close(b)
		b.StartTimer()
	}
	b.ReportMetric(float64(elapsed.Nanoseconds())/float64(turns), "batch-ns/session")
}

type concurrencyFixture struct {
	manager   *Manager
	providers map[string]*concurrencyProvider
	sessions  []*Session
	subs      []*Subscription
	dir       string
}

func newConcurrencyFixture(b *testing.B, dir, name string, count int) *concurrencyFixture {
	b.Helper()
	runDir, err := os.MkdirTemp(dir, "sessions-")
	if err != nil {
		b.Fatal(err)
	}
	f := &concurrencyFixture{providers: make(map[string]*concurrencyProvider), dir: runDir}
	f.manager, err = NewManager(Deps{
		Dir: runDir, UserHome: dir, ConfigDir: dir,
		Subagents: concurrencyMachines{name: name},
		Runtime: func(settings event.Settings) (agent.Runtime, error) {
			return agent.Native{Provider: f.providers[settings.Model]}, nil
		},
	})
	if err != nil {
		b.Fatal(err)
	}
	for index := range count {
		f.add(b, dir, name, index)
	}
	return f
}

func (f *concurrencyFixture) add(b *testing.B, dir, name string, index int) {
	b.Helper()
	model := strconv.Itoa(index)
	s, err := f.manager.Create(event.NewID(), dir, os.Environ(), event.Settings{
		Model: model, Permissions: event.FullAccess,
	}, nil)
	if err != nil {
		b.Fatal(err)
	}
	f.providers[model] = &concurrencyProvider{calls: concurrencyCalls(b, s, dir, name)}
	sub, err := s.Subscribe(0, "")
	if err != nil {
		b.Fatal(err)
	}
	f.sessions = append(f.sessions, s)
	f.subs = append(f.subs, sub)
}

func concurrencyCalls(b *testing.B, s *Session, dir, name string) []llm.ToolCall {
	b.Helper()
	if name == "mixed_polls" || name == "same_process_polls" {
		return concurrencyPolls(b, s, dir, name)
	}
	calls := make([]llm.ToolCall, 16)
	for i := range calls {
		calls[i] = llm.ToolCall{
			ID:        strconv.Itoa(i),
			Name:      tool.MachinesTool,
			Arguments: []byte(`{}`),
		}
		if strings.HasSuffix(name, "files") {
			calls[i].Name = "read_file"
			start := 1
			if name == "late_page_files" {
				start = 150000
			}
			calls[i].Arguments = fmt.Appendf(
				nil,
				`{"path":"input-%d.txt","start_line":%d,"line_count":100}`,
				i,
				start,
			)
		}
	}
	return calls
}

func concurrencyPolls(b *testing.B, s *Session, dir, name string) []llm.ToolCall {
	b.Helper()
	processes := make([]string, 3)
	for i := range processes {
		observation, err := s.shells.Run(b.Context(), "sleep 3600", dir, 0)
		if err != nil {
			b.Fatal(err)
		}
		processes[i] = observation.ID
	}
	indices, yields := []int{0, 1, 0, 2}, []int{10, 40, 10, 40}
	if name == "same_process_polls" {
		indices, yields = []int{0, 0, 0, 0}, []int{20, 20, 20, 20}
	}
	calls := make([]llm.ToolCall, len(indices))
	for i, process := range indices {
		args, err := json.Marshal(
			map[string]any{"action": "poll", "id": processes[process], "yield_ms": yields[i]},
		)
		if err != nil {
			b.Fatal(err)
		}
		calls[i] = llm.ToolCall{ID: strconv.Itoa(i), Name: "shell", Arguments: args}
	}
	return append(
		calls,
		llm.ToolCall{ID: "file", Name: "read_file", Arguments: []byte(`{"path":"input-0.txt"}`)},
	)
}

func (f *concurrencyFixture) run(b *testing.B) {
	b.Helper()
	for _, s := range f.sessions {
		if err := s.Submit(
			"benchmark",
			event.Input{ID: event.NewID(), Mode: event.Queue, Text: "run fixture"},
		); err != nil {
			b.Fatal(err)
		}
	}
	for _, sub := range f.subs {
		awaitConcurrencyEnd(b, sub)
	}
}

func awaitConcurrencyEnd(b *testing.B, sub *Subscription) {
	b.Helper()
	timer := time.NewTimer(10 * time.Second)
	defer timer.Stop()
	for {
		select {
		case e, ok := <-sub.C:
			if !ok {
				b.Fatal("subscription closed before turn end")
			}
			if concurrencyEnded(b, e) {
				return
			}
		case <-timer.C:
			b.Fatal("fixture turn timed out")
		}
	}
}

func concurrencyEnded(b *testing.B, e event.Event) bool {
	b.Helper()
	if e.Type != event.TypeTurnEnd {
		return false
	}
	if e.TurnEnd.Status != event.Done {
		b.Fatalf("fixture turn failed: %+v", e.TurnEnd)
	}
	return true
}

func (f *concurrencyFixture) check(b *testing.B) time.Duration {
	b.Helper()
	var elapsed time.Duration
	for _, p := range f.providers {
		if !p.checked {
			b.Fatal("next model request did not receive all ordered tool results")
		}
		elapsed += p.elapsed
	}
	for _, s := range f.sessions {
		for _, message := range s.snapshot().Messages {
			checkConcurrencyMessage(b, message)
		}
	}
	return elapsed
}

func checkConcurrencyMessage(b *testing.B, message event.Message) {
	b.Helper()
	if message.Role != llm.Tool {
		return
	}
	if message.Failed || message.Skipped || message.Run == nil {
		b.Fatalf("fixture result did not execute successfully: %+v", message)
	}
}

func (f *concurrencyFixture) close(b *testing.B) {
	b.Helper()
	for _, sub := range f.subs {
		sub.Close()
	}
	if err := f.manager.Shutdown(); err != nil {
		b.Fatal(err)
	}
	if err := os.RemoveAll(f.dir); err != nil {
		b.Fatal(err)
	}
}
