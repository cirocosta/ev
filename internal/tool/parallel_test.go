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
		if got := s.ParallelRead(spec.Name); got != want[spec.Name] {
			t.Errorf("%s parallel read = %v, want %v", spec.Name, got, want[spec.Name])
		}
	}
	// no approval effect is not proof that a new tool is safe to overlap.
	s.tools = append(s.tools, Tool{Spec: llm.ToolSpec{Name: "new_stateful_tool"}})
	for _, name := range []string{"new_stateful_tool", "unknown", "mcp_search", "mcp_select_tool", "mcp_fixture"} {
		if s.ParallelRead(name) {
			t.Errorf("%s became parallel without an opt-in", name)
		}
	}
}

func TestParallelReadUsesExecutionLookupPrecedence(t *testing.T) {
	s := &Set{tools: []Tool{
		{Spec: llm.ToolSpec{Name: "read_file"}},
		{Spec: llm.ToolSpec{Name: "read_file"}, ParallelRead: true},
	}}
	if s.ParallelRead("read_file") {
		t.Fatal("parallel policy did not use the same tool that Run finds")
	}
}
