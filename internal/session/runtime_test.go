package session

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/claude"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

// recordingRuntime notes the settings and turns it was given.
type recordingRuntime struct {
	settings chan event.Settings
	turns    chan agent.Turn
}

func (r recordingRuntime) Run(ctx context.Context, t agent.Turn) (llm.Usage, error) {
	if call := tool.CallFrom(ctx); call.Session == "" || call.Turn == "" {
		return llm.Usage{}, errors.New("missing the session's tool call")
	}
	r.turns <- t
	return llm.Usage{}, t.Host.Record(event.Message{
		Message: llm.Message{Role: llm.Assistant, Text: "ok"},
	})
}

func TestRuntimeFollowsTheSessionsProvider(t *testing.T) {
	h := newHarness(t)
	r := recordingRuntime{settings: make(chan event.Settings, 2), turns: make(chan agent.Turn, 2)}
	h.manager.deps.Runtime = func(s event.Settings) (agent.Runtime, error) {
		r.settings <- s
		return r, nil
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	await(t, sub, event.TypeTurnEnd)
	s.Claim("a")
	if err := s.Configure("a", event.Change{Provider: "other", Model: "m"}); err != nil {
		t.Fatal(err)
	}
	submit(t, s, "a", event.Queue, "second")
	await(t, sub, event.TypeTurnEnd)
	if first, second := <-r.settings, <-r.settings; first.Provider != "" ||
		second.Provider != "other" || second.Model != "m" {
		t.Fatalf("settings = %+v, %+v", first, second)
	}
	turn := <-r.turns
	if turn.Session.Cwd != h.dir || turn.Tools == nil || turn.Instructions == "" ||
		turn.Blob == nil || turn.Prepare == nil {
		t.Fatalf("turn = %+v", turn)
	}
}

func TestUnknownRuntimeFailsTheTurn(t *testing.T) {
	h := newHarness(t)
	h.manager.deps.Runtime = func(event.Settings) (agent.Runtime, error) {
		return nil, errors.New("unknown provider")
	}
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Failed ||
		end.Error != "unknown provider" {
		t.Fatalf("end = %+v", end)
	}
}

// fakeClaude is a Claude Code CLI that answers the handshake, keeps each
// run's arguments and user message in dir, and then runs the scenario in
// dir, a shell script.
const fakeClaude = `#!/bin/sh
say() { printf '%s\n' "$1"; }
result='{"type":"result","subtype":"success","is_error":false,"usage":{"input_tokens":7,"output_tokens":3}}'
IFS= read -r init
say '{"type":"control_response","response":{"subtype":"success","request_id":"ev-initialize"}}'
IFS= read -r user
n=$(ls "$FAKE_DIR" | grep -c '^user-')
printf '%s' "$user" > "$FAKE_DIR/user-$n"
printf '%s\n' "$@" > "$FAKE_DIR/args-$n"
. "$FAKE_DIR/scenario"
`

const replyScenario = `
say '{"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}'
say '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"answer"}}}'
say '{"type":"assistant","message":{"id":"m","content":[{"type":"text","text":"answer"}]}}'
say "$result"
`

const toolScenario = `
say '{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"touch marker"}}]}}'
say '{"type":"control_request","request_id":"hook","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"toolu_1","input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"touch marker"}}}}'
IFS= read -r hook
say '{"type":"control_request","request_id":"permission","request":{"subtype":"can_use_tool","tool_use_id":"toolu_1","tool_name":"Bash","input":{"command":"touch marker"}}}'
IFS= read -r permission
case "$permission" in
*'"behavior":"allow"'*) touch "$FAKE_DIR/marker"; out=done; failed=false;;
*) out=denied; failed=true;;
esac
say '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"'$out'","is_error":'$failed'}]}}'
say '{"type":"assistant","message":{"id":"n","content":[{"type":"text","text":"finished"}]}}'
say "$result"
`

const hangingToolScenario = `
say '{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"sleep 60"}}]}}'
sleep 30
`

// steeringScenario holds the first run until dir has a release file.
const steeringScenario = `
if [ "$n" = 0 ]; then
  while [ ! -e "$FAKE_DIR/release" ]; do sleep 0.01; done
fi
say '{"type":"assistant","message":{"id":"m'$n'","content":[{"type":"text","text":"answer"}]}}'
say "$result"
`

type claudeHarness struct {
	*harness
	fake string
}

// newClaudeHarness runs every session with Claude Code faked by scenario.
func newClaudeHarness(t *testing.T, scenario string) *claudeHarness {
	t.Helper()
	h := newHarness(t)
	fake := t.TempDir()
	executable := filepath.Join(t.TempDir(), "claude")
	for path, body := range map[string]string{
		executable:                      fakeClaude,
		filepath.Join(fake, "scenario"): scenario,
	} {
		if err := os.WriteFile(path, []byte(body), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	h.manager.deps.Runtime = func(s event.Settings) (agent.Runtime, error) {
		return claude.Runtime{Executable: executable, Model: s.Model}, nil
	}
	return &claudeHarness{harness: h, fake: fake}
}

func (h *claudeHarness) create(permissions string) *Session {
	h.t.Helper()
	env := []string{"FAKE_DIR=" + h.fake, "PATH=" + os.Getenv("PATH")}
	s, err := h.manager.Create(event.NewID(), h.dir, env, event.Settings{
		Provider: claude.Name, Model: claude.DefaultModel, Permissions: permissions,
	}, nil)
	if err != nil {
		h.t.Fatal(err)
	}
	return s
}

// run returns what run n of the fake received: its arguments and its
// user message.
func (h *claudeHarness) run(n int) (string, string) {
	h.t.Helper()
	read := func(name string) string {
		data, err := os.ReadFile(filepath.Join(h.fake, name))
		if err != nil {
			h.t.Fatal(err)
		}
		return string(data)
	}
	suffix := string(rune('0' + n))
	return read("args-" + suffix), read("user-" + suffix)
}

func (h *claudeHarness) wait(name string) {
	h.t.Helper()
	deadline := time.Now().Add(10 * time.Second)
	for {
		if _, err := os.Stat(filepath.Join(h.fake, name)); err == nil {
			return
		}
		if time.Now().After(deadline) {
			h.t.Fatalf("the fake never wrote %s", name)
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func messages(s *Session) []event.Message {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]event.Message(nil), s.state.Messages...)
}

func TestClaudeReplies(t *testing.T) {
	h := newClaudeHarness(t, replyScenario)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "hello")
	end := await(t, sub, event.TypeTurnEnd).TurnEnd
	if end.Status != event.Done || end.Usage.InputTokens != 7 || end.Usage.OutputTokens != 3 {
		t.Fatalf("end = %+v", end)
	}
	got := messages(s)
	if len(got) != 2 || got[1].Role != llm.Assistant || got[1].Text != "answer" {
		t.Fatalf("messages = %+v", got)
	}
	args, user := h.run(0)
	if !strings.Contains(user, "hello") || !strings.Contains(args, "Working directory: "+h.dir) {
		t.Fatalf("args %q, user %q", args, user)
	}
	// the default model leaves the choice to Claude Code.
	if strings.Contains(args, "--model") || strings.Contains(args, "ev's") {
		t.Fatalf("args = %q", args)
	}
	s.mu.Lock()
	settings := s.state.Session.Settings
	s.mu.Unlock()
	if settings.Provider != claude.Name || settings.Model != claude.DefaultModel {
		t.Fatalf("the runtime changed the settings: %+v", settings)
	}
}

func TestClaudeAsksForApproval(t *testing.T) {
	for _, approved := range []bool{true, false} {
		t.Run(map[bool]string{true: "approved", false: "denied"}[approved], func(t *testing.T) {
			h := newClaudeHarness(t, toolScenario)
			s := h.create(event.Ask)
			sub := subscribe(t, s)
			submit(t, s, "a", event.Queue, "touch the marker")
			approval := await(t, sub, event.TypeApproval).Approval
			if approval.CallID != "toolu_1" || approval.Tool != "Bash" {
				t.Fatalf("approval = %+v", approval)
			}
			decision := event.Decision{Approval: approval.ID, Approved: approved}
			if err := s.Decide("a", decision); err != nil {
				t.Fatal(err)
			}
			if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
				t.Fatalf("end = %+v", end)
			}
			_, err := os.Stat(filepath.Join(h.fake, "marker"))
			if ran := err == nil; ran != approved {
				t.Fatalf("approved %v, ran %v", approved, ran)
			}
			got := messages(s)
			result := got[2]
			if result.Role != llm.Tool || result.ToolCallID != "toolu_1" ||
				result.Failed == approved {
				t.Fatalf("messages = %+v", got)
			}
		})
	}
}

func TestClaudeInterruptClosesOpenCalls(t *testing.T) {
	h := newClaudeHarness(t, hangingToolScenario)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "sleep")
	for {
		e := await(t, sub, event.TypeMessage)
		if len(e.Message.ToolCalls) > 0 {
			break
		}
	}
	if err := s.Interrupt("a", s.Info().Turn); err != nil {
		t.Fatal(err)
	}
	if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Interrupted {
		t.Fatalf("end = %+v", end)
	}
	got := messages(s)
	last := got[len(got)-1]
	if last.Role != llm.Tool || last.ToolCallID != "toolu_1" || !last.Failed {
		t.Fatalf("messages = %+v", got)
	}
	s.mu.Lock()
	open := s.state.OpenCalls()
	s.mu.Unlock()
	if len(open) != 0 {
		t.Fatalf("open calls = %+v", open)
	}
}

func TestClaudeSteeringStartsAnotherRun(t *testing.T) {
	h := newClaudeHarness(t, steeringScenario)
	s := h.create(event.FullAccess)
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "first")
	h.wait("user-0")
	submit(t, s, "a", event.Steer, "second")
	if err := os.WriteFile(filepath.Join(h.fake, "release"), nil, 0o600); err != nil {
		t.Fatal(err)
	}
	end := await(t, sub, event.TypeTurnEnd).TurnEnd
	if end.Status != event.Done || end.Usage.InputTokens != 14 {
		t.Fatalf("end = %+v", end)
	}
	_, first := h.run(0)
	_, second := h.run(1)
	if strings.Contains(first, "second") || !strings.Contains(second, "second") {
		t.Fatalf("runs: %q, %q", first, second)
	}
	if n := countType(s, event.TypeTurnStart); n != 1 {
		t.Fatalf("%d turns, want 1", n)
	}
}

func TestClaudeLoadsRequestedSkills(t *testing.T) {
	for _, steering := range []bool{false, true} {
		t.Run(map[bool]string{false: "initial", true: "steering"}[steering], func(t *testing.T) {
			h := newClaudeHarness(t, steeringScenario)
			path := writeSkill(
				t,
				filepath.Join(h.dir, ".agents", "skills"),
				"review",
				"---\nname: review\ndescription: Review code.\n---\nCLAUDE_SKILL_BODY",
			)
			s := h.create(event.FullAccess)
			sub := subscribe(t, s)
			request := "use $review twice: $review"
			initial := request
			if steering {
				initial = "inspect the project"
			}
			submit(t, s, "a", event.Queue, initial)
			h.wait("user-0")
			submit(t, s, "a", event.Steer, request)
			if err := os.WriteFile(filepath.Join(h.fake, "release"), nil, 0o600); err != nil {
				t.Fatal(err)
			}
			if end := await(t, sub, event.TypeTurnEnd).TurnEnd; end.Status != event.Done {
				t.Fatalf("end = %+v", end)
			}
			args, first := h.run(0)
			_, second := h.run(1)
			if !strings.Contains(args, path) || !strings.Contains(args, "native Read") ||
				strings.Contains(args, "CLAUDE_SKILL_BODY") {
				t.Errorf("skill catalog: %s", args)
			}
			want := 1
			if steering {
				want = 0
			}
			if n := strings.Count(first, "CLAUDE_SKILL_BODY"); n != want {
				t.Errorf("first run has %d skill bodies, want %d", n, want)
			}
			if n := strings.Count(second, "CLAUDE_SKILL_BODY"); n != 1 {
				t.Errorf("second run has %d skill bodies, want 1", n)
			}
		})
	}
}

func TestClaudeSkillLoadErrorFailsBeforeARun(t *testing.T) {
	h := newClaudeHarness(t, replyScenario)
	path := writeSkill(
		t,
		filepath.Join(h.dir, ".agents", "skills"),
		"review",
		"---\ndescription: Review.\n---\nbody",
	)
	s := h.create(event.FullAccess)
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	sub := subscribe(t, s)
	submit(t, s, "a", event.Queue, "use $review")
	end := await(t, sub, event.TypeTurnEnd).TurnEnd
	if !strings.Contains(end.Error, "load requested skill") {
		t.Fatalf("end = %+v", end)
	}
	if _, err := os.Stat(filepath.Join(h.fake, "user-0")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("claude ran: %v", err)
	}
}
