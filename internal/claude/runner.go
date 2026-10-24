package claude

import (
	"bufio"
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"sync"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

const (
	// maxFrameBytes bounds one stream-json line; the Claude Code CLI
	// puts a whole message or tool result on one line, so this only
	// stops a runaway process, and a session log could not hold more.
	maxFrameBytes  = 64 << 20
	initializeID   = "ev-initialize"
	frameQueueSize = 256
	frameQueueWait = 5 * time.Second
	// stopGrace is how long Claude Code has to stop its tools and end.
	stopGrace = 3 * time.Second
)

// run runs one Claude Code process over the turn's conversation and
// stops it, with whatever it started, before returning.
func (r Runtime) run(ctx context.Context, t agent.Turn, instructions string) (llm.Usage, error) {
	content, err := history(t.Host.Conversation(), t.Blob)
	if err != nil {
		return llm.Usage{}, err
	}
	if err := ctx.Err(); err != nil {
		return llm.Usage{}, err
	}
	if t.CapturePrompt != nil {
		if err := t.CapturePrompt(
			agent.PromptCapture{Prompt: event.Prompt{Instructions: instructions, Scope: "append"}},
		); err != nil {
			return llm.Usage{}, err
		}
	}
	proc, err := r.start(t.Session.Cwd, t.Env, instructions)
	if err != nil {
		return llm.Usage{}, err
	}
	runCtx, cancel := context.WithCancel(ctx)
	stopped := make(chan struct{})
	go func() {
		defer close(stopped)
		<-runCtx.Done()
		proc.stop()
	}()
	defer func() {
		cancel()
		<-stopped
	}()
	var writeMu sync.Mutex
	encoder := json.NewEncoder(proc.stdin)
	send := func(value any) error {
		writeMu.Lock()
		defer writeMu.Unlock()
		if err := encoder.Encode(value); err != nil {
			return fmt.Errorf("write Claude input: %w", err)
		}
		return nil
	}
	p := &protocol{host: t.Host, send: send}
	frames := make(chan []byte, frameQueueSize)
	readErr := make(chan error, 1)
	go readFrames(runCtx, proc.stdout, frames, readErr, p.cancel, cancel)
	if err := send(initializeRequest()); err != nil {
		return llm.Usage{}, err
	}
	return runFrames(ctx, runCtx, frames, readErr, p, send, content)
}

// process is a Claude Code CLI running in a process group of its own.
type process struct {
	cmd    *exec.Cmd
	stdin  io.WriteCloser
	stdout *os.File
	exited chan struct{}
}

func (r Runtime) start(dir string, env []string, instructions string) (*process, error) {
	cmd := exec.Command(cmp.Or(r.Executable, Name), r.args(instructions)...)
	cmd.Dir = dir
	cmd.Env = runnerEnv(env)
	cmd.SysProcAttr = &syscall.SysProcAttr{Setpgid: true}
	stdin, err := cmd.StdinPipe()
	if err != nil {
		return nil, fmt.Errorf("prepare Claude input: %w", err)
	}
	// a pipe of our own, unlike StdoutPipe, stays readable while Wait
	// reaps the process.
	stdout, w, err := os.Pipe()
	if err != nil {
		_ = stdin.Close()
		return nil, fmt.Errorf("prepare Claude output: %w", err)
	}
	cmd.Stdout = w
	err = cmd.Start()
	_ = w.Close()
	if err != nil {
		_ = stdin.Close()
		_ = stdout.Close()
		return nil, fmt.Errorf(
			"start Claude Code: install the claude CLI, run claude auth login, and check the executable and session directory: %w",
			err,
		)
	}
	p := &process{cmd: cmd, stdin: stdin, stdout: stdout, exited: make(chan struct{})}
	go func() {
		_ = cmd.Wait()
		close(p.exited)
	}()
	return p, nil
}

// stop asks Claude Code to end, which stops the tool processes it
// started in process groups of their own, then kills what is left of
// its group: native descendants must not outlive a turn.
func (p *process) stop() {
	pid := p.cmd.Process.Pid
	_ = syscall.Kill(-pid, syscall.SIGTERM)
	select {
	case <-p.exited:
	case <-time.After(stopGrace):
	}
	_ = syscall.Kill(-pid, syscall.SIGKILL)
	<-p.exited
	_ = p.stdin.Close()
	_ = p.stdout.Close()
}

func runnerEnv(env []string) []string {
	if env == nil {
		env = os.Environ()
	}
	return append(append([]string{}, env...), "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS=1")
}

func (r Runtime) args(instructions string) []string {
	args := []string{
		"--print",
		"--input-format",
		"stream-json",
		"--output-format",
		"stream-json",
		"--verbose",
		"--include-partial-messages",
		"--permission-prompt-tool",
		"stdio",
		"--permission-mode",
		"manual",
		// safe mode disables custom execution without discarding model defaults.
		"--safe-mode",
		// child tool attribution is not yet represented in ev's approval UI.
		"--disallowedTools",
		"Agent",
		"Task",
		"--strict-mcp-config",
		"--mcp-config",
		`{"mcpServers":{}}`,
		"--no-session-persistence",
	}
	if r.Model != "" && r.Model != DefaultModel {
		args = append(args, "--model", r.Model)
	}
	if instructions != "" {
		args = append(args, "--append-system-prompt", instructions)
	}
	return args
}

func initializeRequest() any {
	return map[string]any{
		"type":       "control_request",
		"request_id": initializeID,
		"request": map[string]any{
			"subtype": "initialize",
			"hooks": map[string]any{
				"PreToolUse": []any{map[string]any{"hookCallbackIds": []string{"ev-before-tool"}}},
			},
		},
	}
}

func readFrames(
	ctx context.Context,
	reader io.Reader,
	frames chan<- []byte,
	result chan<- error,
	cancelApproval func(string),
	cancel context.CancelFunc,
) {
	defer close(frames)
	defer cancel()
	lines := bufio.NewReaderSize(reader, 64<<10)
	for {
		raw, err := readLine(lines)
		if err != nil {
			result <- err
			return
		}
		var frame struct {
			Type      string `json:"type"`
			RequestID string `json:"request_id"`
		}
		if err := json.Unmarshal(raw, &frame); err != nil {
			result <- errors.New("claude returned malformed stream JSON")
			return
		}
		if frame.Type == "control_cancel_request" {
			cancelApproval(frame.RequestID)
			continue
		}
		if err := queueFrame(ctx, frames, raw); err != nil {
			result <- err
			return
		}
	}
}

// readLine returns the next line of r without its newline, in a slice of
// its own. A line longer than r's buffer is gathered in pieces, so its
// size is bounded only by maxFrameBytes.
func readLine(r *bufio.Reader) ([]byte, error) {
	piece, err := r.ReadSlice('\n')
	line := append([]byte(nil), piece...)
	for err == bufio.ErrBufferFull {
		if len(line) > maxFrameBytes {
			return nil, fmt.Errorf(
				"claude output line exceeds %d MiB; ask for smaller tool output and retry",
				maxFrameBytes>>20,
			)
		}
		piece, err = r.ReadSlice('\n')
		line = append(line, piece...)
	}
	if err == nil {
		return line[:len(line)-1], nil
	}
	if !errors.Is(err, io.EOF) {
		return nil, fmt.Errorf("read Claude output: %w", err)
	}
	if len(line) > 0 {
		return line, nil
	}
	return nil, errors.New(
		"claude exited without a result; check authentication with claude auth status",
	)
}

func queueFrame(ctx context.Context, frames chan<- []byte, raw []byte) error {
	// absorb scheduling and disk latency without allowing a stalled host to grow memory.
	timer := time.NewTimer(frameQueueWait)
	defer timer.Stop()
	select {
	case frames <- raw:
		return nil
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return errors.New(
			"claude output queue exceeded its limit after waiting 5s for the host; check slow storage or approval handling and retry",
		)
	}
}

func nextFrame(ctx context.Context, frames <-chan []byte, readErr <-chan error) ([]byte, error) {
	select {
	case <-ctx.Done():
		return nil, ctx.Err()
	case raw, ok := <-frames:
		if !ok {
			return nil, <-readErr
		}
		return raw, nil
	}
}

func awaitInitialization(ctx context.Context, frames <-chan []byte, readErr <-chan error) error {
	for {
		raw, err := nextFrame(ctx, frames, readErr)
		if err != nil {
			return err
		}
		ready, err := initializationResponse(raw)
		if ready || err != nil {
			return err
		}
	}
}

func runFrames(
	ctx, consumeCtx context.Context,
	frames <-chan []byte,
	readErr <-chan error,
	p *protocol,
	send func(any) error,
	content json.RawMessage,
) (llm.Usage, error) {
	if err := awaitInitialization(ctx, frames, readErr); err != nil {
		return llm.Usage{}, err
	}
	user := map[string]any{
		"type":               "user",
		"message":            map[string]any{"role": "user", "content": content},
		"parent_tool_use_id": nil,
		"session_id":         "",
	}
	if err := send(user); err != nil {
		return llm.Usage{}, err
	}
	for {
		raw, err := nextFrame(ctx, frames, readErr)
		if err != nil {
			return llm.Usage{}, err
		}
		done, usage, err := p.consume(consumeCtx, raw)
		if err != nil || done {
			return usage, err
		}
	}
}

func initializationResponse(raw []byte) (bool, error) {
	var frame struct {
		Type     string `json:"type"`
		Response struct {
			Subtype   string `json:"subtype"`
			RequestID string `json:"request_id"`
		} `json:"response"`
	}
	if err := json.Unmarshal(raw, &frame); err != nil {
		return false, errors.New("claude returned malformed initialization JSON")
	}
	if frame.Type == "result" {
		return false, errors.New("claude failed before initialization; check claude auth status")
	}
	if frame.Type != "control_response" || frame.Response.RequestID != initializeID {
		return false, nil
	}
	if frame.Response.Subtype != "success" {
		return false, errors.New(
			"claude initialization failed; update Claude Code and check claude auth status",
		)
	}
	return true, nil
}
