package tool

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"slices"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/shell"
)

type fakeSubagents struct {
	calls    []Call
	requests []SubagentRequest
	result   string
	failed   bool
	machines error
}

func (f *fakeSubagents) Run(_ context.Context, call Call, request SubagentRequest) (string, bool) {
	f.calls = append(f.calls, call)
	f.requests = append(f.requests, request)
	return f.result, f.failed
}

func (f *fakeSubagents) Machines(context.Context) (string, error) {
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
	with := names(newSubagentSet(t, &fakeSubagents{}))
	if !slices.Contains(with, SubagentTool) || !slices.Contains(with, MachinesTool) {
		t.Fatalf("tools with a runner = %v", with)
	}
	for _, spec := range newSubagentSet(t, &fakeSubagents{}).Specs() {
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
	if s.Effect(call) != "" {
		t.Fatal("subagent has an effect")
	}
	out, failed := s.Run(ctx, call)
	if failed || out != runner.result {
		t.Fatalf("run = %q, %v", out, failed)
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
		{`{"task":"x","extra":1}`, "invalid arguments"},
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
	if s.Effect(call) != "" {
		t.Fatal("machines has an effect")
	}
	if out, failed := s.Run(t.Context(), call); failed || out != "xps\n  linux/amd64" {
		t.Fatalf("machines = %q, %v", out, failed)
	}
	if out, failed := run(
		t,
		s,
		MachinesTool,
		`{"x":1}`,
	); !failed ||
		!strings.Contains(out, "invalid") {
		t.Fatalf("machines with arguments = %q, %v", out, failed)
	}
	broken := newSubagentSet(t, &fakeSubagents{machines: errors.New("no tailnet")})
	if out, failed := run(t, broken, MachinesTool, `{}`); !failed || out != "error: no tailnet" {
		t.Fatalf("machines error = %q, %v", out, failed)
	}
}
