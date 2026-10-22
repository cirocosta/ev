package tool

import (
	"testing"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/skill"
)

func TestParallelReadsRequireExplicitOptIn(t *testing.T) {
	s := newSubagentSet(t, &fakeSubagents{}).
		WithSkills([]skill.Skill{{Name: "fixture", Path: "/fixture/SKILL.md"}}).
		Asking().Remembering(nil)
	want := map[string]bool{
		"read_file": true, "glob_files": true, "grep_files": true,
		"skill": true, MachinesTool: true,
	}
	for _, spec := range s.Specs() {
		if got := s.ReadKey(llm.ToolCall{Name: spec.Name}) != ""; got != want[spec.Name] {
			t.Errorf("%s parallel read = %v, want %v", spec.Name, got, want[spec.Name])
		}
	}
	// no approval effect is not proof that a new tool is safe to overlap.
	s.tools = append(s.tools, Tool{Spec: llm.ToolSpec{Name: "new_stateful_tool"}})
	for _, name := range []string{"new_stateful_tool", "unknown", "mcp_search", "mcp_select_tool", "mcp_fixture"} {
		if s.ReadKey(llm.ToolCall{Name: name}) != "" {
			t.Errorf("%s became parallel without an opt-in", name)
		}
	}
}

func TestParallelReadUsesExecutionLookupPrecedence(t *testing.T) {
	s := &Set{tools: []Tool{
		{Spec: llm.ToolSpec{Name: "read_file"}},
		{Spec: llm.ToolSpec{Name: "read_file"}, ReadKey: independentRead},
	}}
	if s.ReadKey(llm.ToolCall{Name: "read_file"}) != "" {
		t.Fatal("parallel policy did not use the same tool that Run finds")
	}
}

func TestShellReadKeysAreStrictAndPreserveExactProcessIDs(t *testing.T) {
	s := New(t.TempDir(), nil, nil)
	for _, test := range []struct{ args, want string }{
		{`{"action":"poll","id":"sh1"}`, "shell/sh1"},
		{`{"action":"poll","id":"sh01"}`, "shell/sh01"},
		{`{"action":"poll","id":"*"}`, "shell/*"},
		{`{"action":"list"}`, IndependentRead},
		{`{"action":"run","command":"echo hi"}`, ""},
		{`{"action":"stop","id":"sh1"}`, ""},
		{`{"action":"poll","id":"sh1","other":true}`, ""},
		{`{"action":"poll"}`, ""},
		{`{"action":"poll","id":9}`, ""},
		{`{`, ""},
	} {
		if key := s.ReadKey(
			llm.ToolCall{Name: "shell", Arguments: []byte(test.args)},
		); key != test.want {
			t.Errorf("%s key = %q, want %q", test.args, key, test.want)
		}
	}
}
