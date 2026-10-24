package claude

import (
	"context"
	"errors"
	"io"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// transportHost is a quiet host with a fixed conversation.
type transportHost struct{ messages []llm.Message }

func (transportHost) Text(string)                                  {}
func (transportHost) Thinking()                                    {}
func (transportHost) Activity(string)                              {}
func (transportHost) Record(event.Message) error                   { return nil }
func (h transportHost) Conversation() []llm.Message                { return h.messages }
func (transportHost) Steer() (bool, error)                         { return false, nil }
func (transportHost) PendingSteer() bool                           { return false }
func (transportHost) Compacted(event.Compact, int) error           { return nil }
func (transportHost) CompactionAttempt(event.CompactAttempt) error { return nil }

func (transportHost) Approve(
	context.Context,
	llm.ToolCall,
	string,
) (bool, error) {
	return false, nil
}

func fakeRuntime(t *testing.T, body string) Runtime {
	t.Helper()
	path := filepath.Join(t.TempDir(), "claude")
	if err := os.WriteFile(path, []byte("#!/bin/sh\n"+body), 0o700); err != nil {
		t.Fatal(err)
	}
	return Runtime{Executable: path}
}

func runIn(dir string, host agent.Host) agent.Turn {
	return agent.Turn{Host: host, Session: event.Session{Cwd: dir}}
}

const fakeInitialize = `IFS= read -r init
for required in ev-initialize PreToolUse ev-before-tool; do
case "$init" in *"$required"*) ;; *) exit 21;; esac
done
printf '%s\n' '{"type":"control_response","response":{"subtype":"success","request_id":"ev-initialize"}}'
IFS= read -r user
case "$user" in *'"type":"user"'*) ;; *) exit 22;; esac
`

const fakeResult = `printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":7,"output_tokens":3}}'
sleep 30
`

func TestRunnerHandshake(t *testing.T) {
	dir := t.TempDir()
	r := fakeRuntime(t, `printf '%s\n' "$@" > args
printf '%s' "$TRANSPORT_TEST" > env
pwd > cwd
`+fakeInitialize+fakeResult)
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
	defer cancel()
	usage, err := r.Run(ctx, agent.Turn{
		Host:    transportHost{messages: []llm.Message{{Role: llm.User, Text: "hello"}}},
		Session: event.Session{Cwd: dir, Instructions: "project instructions"},
		Env:     []string{"TRANSPORT_TEST=isolated"},
	})
	if err != nil {
		t.Fatal(err)
	}
	if usage.InputTokens != 7 || usage.OutputTokens != 3 {
		t.Fatalf("usage = %+v", usage)
	}
	args, err := os.ReadFile(filepath.Join(dir, "args"))
	if err != nil {
		t.Fatal(err)
	}
	for _, flag := range []string{"--safe-mode", "--strict-mcp-config", "--no-session-persistence", "--append-system-prompt\nWorking directory: " + dir, "project instructions"} {
		if !strings.Contains(string(args), flag) {
			t.Errorf("missing argument %q: %s", flag, args)
		}
	}
	for _, flag := range []string{"--model", "--effort", "--setting-sources"} {
		if strings.Contains(string(args), flag) {
			t.Errorf("unexpected %s", flag)
		}
	}
	env, _ := os.ReadFile(filepath.Join(dir, "env"))
	if string(env) != "isolated" {
		t.Errorf("env = %q", env)
	}
	cwd, _ := os.ReadFile(filepath.Join(dir, "cwd"))
	resolvedDir, err := filepath.EvalSymlinks(dir)
	if err != nil {
		t.Fatal(err)
	}
	if strings.TrimSpace(string(cwd)) != resolvedDir {
		t.Errorf("cwd = %q", cwd)
	}
}

func TestRunnerFailures(t *testing.T) {
	tests := []struct{ name, body, want string }{
		{"initialization", `IFS= read -r init
printf '%s\n' '{"type":"control_response","response":{"subtype":"error","request_id":"ev-initialize","error":"SECRET"}}'
IFS= read -r unexpected
`, "initialization failed"},
		{"missing result", fakeInitialize + "exit 0\n", "without a result"},
		{"malformed", fakeInitialize + "printf 'not-json\\n'\n", "malformed"},
		{"truncated", fakeInitialize + `printf '{"type":'` + "\n", "malformed"},
		{"stderr", fakeInitialize + "printf SECRET >&2\nexit 1\n", "without a result"},
	}
	for _, tt := range tests {
		t.Run(tt.name, func(t *testing.T) {
			ctx, cancel := context.WithTimeout(context.Background(), 3*time.Second)
			defer cancel()
			_, err := fakeRuntime(t, tt.body).Run(ctx, agent.Turn{Host: transportHost{}})
			if err == nil || !strings.Contains(err.Error(), tt.want) {
				t.Fatalf("error = %v; want %q", err, tt.want)
			}
			if strings.Contains(err.Error(), "SECRET") {
				t.Fatal("raw diagnostics leaked")
			}
		})
	}
}

// frameFile writes stream-json frames to a file for a fake claude to
// cat: generating megabytes in the shell takes seconds on a busy machine.
func frameFile(t *testing.T, frames ...string) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "frames")
	if err := os.WriteFile(path, []byte(strings.Join(frames, "\n")+"\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	return path
}

func TestRunnerReadsLongLines(t *testing.T) {
	const size = 3 << 20
	frames := frameFile(
		t,
		`{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"`+
			strings.Repeat("a", size)+`"}]}}`,
		`{"type":"assistant","message":{"id":"m2","content":[{"type":"tool_use","id":"c","name":"Bash","input":{"command":"cat big"}}]}}`,
		`{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":"`+
			strings.Repeat("b", size)+`"}]}}`,
	)
	body := fakeInitialize + "cat '" + frames + "'\n" + fakeResult
	h := &protocolHost{}
	// a hang guard, not a speed bound: under -race each 3 MiB frame costs
	// about half a second of decoding, which a loaded machine stretches.
	ctx, cancel := context.WithTimeout(context.Background(), 30*time.Second)
	defer cancel()
	if _, err := fakeRuntime(t, body).Run(ctx, runIn(t.TempDir(), h)); err != nil {
		t.Fatal(err)
	}
	if len(h.records) != 3 {
		t.Fatalf("recorded %d messages; want 3", len(h.records))
	}
	if text := h.records[0].Text; len(text) != size || strings.Trim(text, "a") != "" {
		t.Fatalf("assistant text has %d bytes; want %d", len(text), size)
	}
	result := h.records[2]
	if result.Role != llm.Tool || result.Text != tool.Cap(strings.Repeat("b", size)) {
		t.Fatalf("tool result has %d bytes; want it cut like a native result", len(result.Text))
	}
}

func TestReaderBoundsLine(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	frames := make(chan []byte, 1)
	result := make(chan error, 1)
	endless := io.MultiReader(strings.NewReader(`{"text":"`), zeros{})
	readFrames(ctx, endless, frames, result, func(string) {}, cancel)
	if err := <-result; err == nil || !strings.Contains(err.Error(), "exceeds 64 MiB") {
		t.Fatalf("error = %v", err)
	}
}

// zeros is an endless reader of zero bytes.
type zeros struct{}

func (zeros) Read(p []byte) (int, error) {
	clear(p)
	return len(p), nil
}

func TestRunnerMissingExecutable(t *testing.T) {
	_, err := (Runtime{Executable: filepath.Join(t.TempDir(), "missing")}).Run(
		context.Background(),
		agent.Turn{Host: transportHost{}},
	)
	if err == nil || !strings.Contains(err.Error(), "install the claude CLI") {
		t.Fatalf("error = %v", err)
	}
}

func TestRunnerKillsDescendants(t *testing.T) {
	for _, success := range []bool{true, false} {
		t.Run(map[bool]string{true: "success", false: "cancellation"}[success], func(t *testing.T) {
			dir := t.TempDir()
			// release only after Run returns, so scheduler delays before cancel
			// cannot let a correctly managed child write the marker early.
			body := fakeInitialize + "(while [ ! -e release ]; do sleep 0.01; done; echo leaked > descendant) &\n"
			if success {
				body += fakeResult
			} else {
				body += "echo ready > ready\nsleep 30\n"
			}
			ctx, cancel := context.WithTimeout(context.Background(), 15*time.Second)
			defer cancel()
			done := make(chan error, 1)
			r := fakeRuntime(t, body)
			go func() { _, err := r.Run(ctx, runIn(dir, transportHost{})); done <- err }()
			if !success {
				deadline := time.Now().Add(10 * time.Second)
				for {
					if _, err := os.Stat(filepath.Join(dir, "ready")); err == nil {
						break
					}
					if time.Now().After(deadline) {
						t.Fatal("runtime did not start")
					}
					time.Sleep(5 * time.Millisecond)
				}
				cancel()
			}
			err := <-done
			if success && err != nil {
				t.Fatal(err)
			}
			if !success && !errors.Is(err, context.Canceled) {
				t.Fatalf("error = %v", err)
			}
			if err := os.WriteFile(filepath.Join(dir, "release"), nil, 0o600); err != nil {
				t.Fatal(err)
			}
			time.Sleep(500 * time.Millisecond)
			if _, err := os.Stat(
				filepath.Join(dir, "descendant"),
			); !errors.Is(
				err,
				os.ErrNotExist,
			) {
				t.Fatalf("descendant survived: %v", err)
			}
		})
	}
}

func TestReaderCancelsWhileOwnerWaits(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	frames := make(chan []byte, 1)
	result := make(chan error, 1)
	var canceled string
	input := strings.NewReader(
		"{\"type\":\"control_request\",\"request_id\":\"approval\"}\n{\"type\":\"control_cancel_request\",\"request_id\":\"approval\"}\n",
	)
	readFrames(ctx, input, frames, result, func(id string) { canceled = id }, cancel)
	if canceled != "approval" {
		t.Fatalf("canceled %q", canceled)
	}
	if len(frames) != 1 {
		t.Fatalf("queued %d frames", len(frames))
	}
	if ctx.Err() == nil {
		t.Fatal("EOF did not cancel pending callback context")
	}
}

func TestReaderBoundsQueue(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	frames := make(chan []byte, 1)
	result := make(chan error, 1)
	start := time.Now()
	readFrames(ctx, strings.NewReader("{}\n{}\n"), frames, result, func(string) {}, cancel)
	if err := <-result; !strings.Contains(err.Error(), "queue exceeded") {
		t.Fatalf("error = %v", err)
	}
	if elapsed := time.Since(
		start,
	); elapsed < frameQueueWait ||
		elapsed > frameQueueWait+2*time.Second {
		t.Fatalf("queue wait = %s; want about %s", elapsed, frameQueueWait)
	}
	if ctx.Err() == nil {
		t.Fatal("overflow did not cancel pending callback context")
	}
	if len(frames) != 1 {
		t.Fatalf("queued %d frames; want bounded queue of 1", len(frames))
	}
}

func TestReaderWaitsForDelayedConsumer(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	frames := make(chan []byte, 16)
	result := make(chan error, 1)
	go readFrames(
		ctx,
		strings.NewReader(strings.Repeat("{}\n", 17)),
		frames,
		result,
		func(string) {},
		cancel,
	)
	// let the reader fill the queue before the consumer resumes.
	time.Sleep(50 * time.Millisecond)
	count := 0
	for range frames {
		count++
	}
	if count != 17 {
		t.Fatalf("received %d frames; want 17", count)
	}
	if err := <-result; !strings.Contains(err.Error(), "without a result") {
		t.Fatalf("error = %v; want normal EOF", err)
	}
}

func TestReaderQueueWaitHonorsCancellation(t *testing.T) {
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	frames := make(chan []byte, 1)
	result := make(chan error, 1)
	go readFrames(ctx, strings.NewReader("{}\n{}\n"), frames, result, func(string) {}, cancel)
	// the queue stays full while the reader waits for room.
	time.Sleep(50 * time.Millisecond)
	cancel()
	select {
	case err := <-result:
		if !errors.Is(err, context.Canceled) {
			t.Fatalf("error = %v", err)
		}
	case <-time.After(time.Second):
		t.Fatal("queue wait ignored cancellation")
	}
}

type blockedApprovalHost struct {
	transportHost
	canceled chan struct{}
}

func (h blockedApprovalHost) Approve(ctx context.Context, _ llm.ToolCall, _ string) (bool, error) {
	<-ctx.Done()
	close(h.canceled)
	return false, ctx.Err()
}

func TestRunnerOverflowCancelsApprovalAndKillsProcess(t *testing.T) {
	dir := t.TempDir()
	body := fakeInitialize + "printf '%s\\n' '" + approvalFrame + "'\n" + `
i=0
while [ "$i" -lt 258 ]; do
printf '%s\n' '{}'
i=$((i + 1))
done
(sleep 6; echo leaked > descendant) &
sleep 30
`
	ctx, cancel := context.WithTimeout(context.Background(), 9*time.Second)
	defer cancel()
	host := blockedApprovalHost{canceled: make(chan struct{})}
	start := time.Now()
	_, err := fakeRuntime(t, body).Run(ctx, runIn(dir, host))
	if err == nil {
		t.Fatal("blocked runtime unexpectedly succeeded")
	}
	if elapsed := time.Since(
		start,
	); elapsed < frameQueueWait ||
		elapsed > frameQueueWait+2*time.Second {
		t.Fatalf("runtime duration = %s; want about %s", elapsed, frameQueueWait)
	}
	select {
	case <-host.canceled:
	default:
		t.Fatal("overflow did not cancel approval")
	}
	// the descendant would write after six seconds if the group survived.
	time.Sleep(time.Until(start.Add(6500 * time.Millisecond)))
	if _, err := os.Stat(filepath.Join(dir, "descendant")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("descendant survived: %v", err)
	}
}

// Claude Code runs tools in process groups of their own, which only it
// can stop: it must be asked to end before its group is killed.
func TestRunnerLetsClaudeStopItsTools(t *testing.T) {
	dir := t.TempDir()
	body := fakeInitialize + `set -m
(while [ ! -e release ]; do sleep 0.01; done; echo leaked > detached) &
tool=$!
set +m
trap 'kill -KILL -- -$tool; exit 143' TERM
echo ready > ready
while :; do sleep 0.05; done
`
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	done := make(chan error, 1)
	go func() { _, err := fakeRuntime(t, body).Run(ctx, runIn(dir, transportHost{})); done <- err }()
	for {
		if _, err := os.Stat(filepath.Join(dir, "ready")); err == nil {
			break
		}
		time.Sleep(5 * time.Millisecond)
	}
	cancel()
	if err := <-done; !errors.Is(err, context.Canceled) {
		t.Fatalf("error = %v", err)
	}
	if err := os.WriteFile(filepath.Join(dir, "release"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	time.Sleep(300 * time.Millisecond)
	if _, err := os.Stat(filepath.Join(dir, "detached")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("the tool survived: %v", err)
	}
}

func TestPromptCaptureStopsClaudeStart(t *testing.T) {
	sentinel := errors.New("journal failed")
	info := event.Session{Cwd: t.TempDir(), Instructions: "frozen instructions"}
	var captured event.Prompt
	_, err := (Runtime{Executable: "/nonexistent/claude"}).Run(context.Background(), agent.Turn{
		Host: transportHost{}, Session: info,
		CapturePrompt: func(p agent.PromptCapture) error { captured = p.Prompt; return sentinel },
	})
	if !errors.Is(err, sentinel) {
		t.Fatalf("capture did not prevent process start: %v", err)
	}
	if captured.Scope != "append" || captured.Instructions != instructions(info) ||
		len(captured.Tools) != 0 {
		t.Fatalf("wrong appended prompt: %+v", captured)
	}
}
