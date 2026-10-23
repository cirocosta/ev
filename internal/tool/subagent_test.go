package tool

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
)

type fakeSubagents struct {
	calls    []Call
	requests []SubagentRequest
	result   string
	failed   bool
	facts    *event.Facts
	machines error
}

func (f *fakeSubagents) Run(_ context.Context, call Call, request SubagentRequest) Result {
	f.calls = append(f.calls, call)
	f.requests = append(f.requests, request)
	return Result{Text: f.result, Failed: f.failed, Facts: f.facts}
}

func (f *fakeSubagents) Machines(context.Context, Call) (string, error) {
	if f.machines != nil {
		return "", f.machines
	}
	return "xps\n  linux/amd64", nil
}

func newSubagentSet(t *testing.T, subagents Subagents) *Set {
	t.Helper()
	shells := shell.New(os.Environ())
	t.Cleanup(shells.Close)
	return New(t.TempDir(), shells, subagents)
}

func names(s *Set) []string {
	var out []string
	for _, spec := range s.Specs() {
		out = append(out, spec.Name)
	}
	return out
}

func TestSubagentToolsOnlyWithARunner(t *testing.T) {
	without := names(newSubagentSet(t, nil))
	if slices.Contains(without, SubagentTool) || slices.Contains(without, MachinesTool) {
		t.Fatalf("tools without a runner = %v", without)
	}
	set := newSubagentSet(t, &fakeSubagents{})
	if with := names(set); !slices.Contains(with, SubagentTool) ||
		!slices.Contains(with, MachinesTool) {
		t.Fatalf("tools with a runner = %v", with)
	}
	for _, spec := range set.Specs() {
		if !json.Valid(spec.Parameters) {
			t.Fatalf("%s parameters = %s", spec.Name, spec.Parameters)
		}
	}
}

func TestSubagentRunsWithTheCall(t *testing.T) {
	runner := &fakeSubagents{result: "subagent abc on xps: done in 1s\n\nok"}
	s := newSubagentSet(t, runner)
	want := Call{ID: "c7", Session: "s1", Dir: "/w", Permissions: "ask", Env: []string{"A=1"}}
	ctx := WithCall(t.Context(), want)
	call := llm.ToolCall{
		ID: "c7", Name: SubagentTool,
		Arguments: json.RawMessage(`{"task":"test","machine":"xps","cwd":"/r"}`),
	}
	if r := s.Run(ctx, call); r.Failed || r.Text != runner.result {
		t.Fatalf("run = %+v", r)
	}
	got := runner.calls[0]
	if got.ID != want.ID || got.Session != want.Session || got.Dir != want.Dir ||
		got.Permissions != want.Permissions || !slices.Equal(got.Env, want.Env) {
		t.Fatalf("call = %+v", got)
	}
	if r := runner.requests[0]; r != (SubagentRequest{Task: "test", Machine: "xps", Cwd: "/r"}) {
		t.Fatalf("request = %+v", r)
	}
}

func TestSubagentFailureKeepsTheText(t *testing.T) {
	runner := &fakeSubagents{result: "subagent abc on xps: interrupted", failed: true}
	out, failed := run(t, newSubagentSet(t, runner), SubagentTool, `{"session":"abc"}`)
	if !failed || out != runner.result {
		t.Fatalf("run = %q, %v", out, failed)
	}
}

func TestSubagentChecksItsArguments(t *testing.T) {
	cases := []struct {
		args, want string
	}{
		{`{}`, "task is required unless session is given"},
		{`{"machine":"xps"}`, "task is required unless session is given"},
		{`{"task":"` + strings.Repeat("a", maxTask+1) + `"}`, "task exceeds 32768 bytes"},
	}
	for _, c := range cases {
		runner := &fakeSubagents{}
		out, failed := run(t, newSubagentSet(t, runner), SubagentTool, c.args)
		if !failed || !strings.Contains(out, c.want) || len(runner.calls) != 0 {
			t.Fatalf("%.40s: run = %q, %v, calls %d", c.args, out, failed, len(runner.calls))
		}
	}
	runner := &fakeSubagents{}
	task := strings.Repeat("a", maxTask)
	if out, failed := run(
		t,
		newSubagentSet(t, runner),
		SubagentTool,
		`{"task":"`+task+`"}`,
	); failed {
		t.Fatalf("task at the limit = %q", out)
	}
}

func TestMachinesListsMachines(t *testing.T) {
	s := newSubagentSet(t, &fakeSubagents{})
	call := llm.ToolCall{ID: "c", Name: MachinesTool, Arguments: json.RawMessage(`{}`)}
	if r := s.Run(t.Context(), call); r.Failed || r.Text != "xps\n  linux/amd64" {
		t.Fatalf("machines = %+v", r)
	}
	broken := newSubagentSet(t, &fakeSubagents{machines: errors.New("no tailnet")})
	if out, failed := run(t, broken, MachinesTool, `{}`); !failed || out != "error: no tailnet" {
		t.Fatalf("machines error = %q, %v", out, failed)
	}
}

func TestSubagentSelectionAndDiscovery(t *testing.T) {
	for _, args := range []string{
		`{"task":"research","provider":"router","model":"zai-org/GLM-5.3-Flash","effort":"low"}`,
		`{"action":"models","machine":"xps"}`,
	} {
		runner := &fakeSubagents{result: "ok"}
		out, failed := run(t, newSubagentSet(t, runner), SubagentTool, args)
		if failed || out != "ok" || len(runner.requests) != 1 {
			t.Fatalf("%s: result %q failed %v, requests %+v", args, out, failed, runner.requests)
		}
		var want SubagentRequest
		if err := json.Unmarshal([]byte(args), &want); err != nil {
			t.Fatal(err)
		}
		if runner.requests[0] != want {
			t.Fatalf("request = %+v, want %+v", runner.requests[0], want)
		}
	}
}

func TestSubagentRejectsAmbiguousSelection(t *testing.T) {
	for _, args := range []string{
		`{"task":"work","effort":"huge"}`,
		`{"task":"work","session":"child"}`,
		`{"session":"child","model":"luna"}`,
		`{"action":"stop","session":"child","provider":"router"}`,
		`{"action":"models","model":"luna"}`,
		`{"action":"models","task":"work"}`,
		`{"action":"models","session":"child"}`,
		`{"action":"models","cwd":"/tmp"}`,
	} {
		t.Run(args, func(t *testing.T) {
			runner := &fakeSubagents{}
			out, failed := run(t, newSubagentSet(t, runner), SubagentTool, args)
			if !failed || len(runner.calls) != 0 {
				t.Fatalf("result %q, failed %v, calls %d", out, failed, len(runner.calls))
			}
		})
	}
}

func TestSubagentMixedModeExplainsValidShapes(t *testing.T) {
	runner := &fakeSubagents{}
	out, failed := run(
		t,
		newSubagentSet(t, runner),
		SubagentTool,
		`{"task":"follow up","session":"child"}`,
	)
	for _, want := range []string{`{"task":"..."}`, `{"session":"child-id"}`, `{"action":"stop","session":"child-id"}`} {
		if !failed || !strings.Contains(out, want) || len(runner.calls) != 0 {
			t.Fatalf("feedback = %q, calls %d", out, len(runner.calls))
		}
	}
}
