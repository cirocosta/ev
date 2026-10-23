package claude

import (
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/skill"
)

func TestRuntimeModel(t *testing.T) {
	for model, want := range map[string]string{"": "", DefaultModel: "", "opus": "--model opus"} {
		args := strings.Join(Runtime{Model: model}.args(""), " ")
		if got := strings.Contains(args, "--model"); got != (want != "") ||
			want != "" && !strings.Contains(args, want) {
			t.Errorf("model %q: %s", model, args)
		}
	}
}

func TestInstructions(t *testing.T) {
	info := event.Session{
		Cwd:          "/project",
		Instructions: "project and user rules",
		Parent:       &event.Parent{},
		Skills:       []skill.Skill{{Name: "review", Path: "/skills/review/SKILL.md"}},
	}
	got := instructions(info)
	for _, want := range []string{info.Cwd, info.Instructions, childInstructions, "native Read", "/skills/review/SKILL.md"} {
		if !strings.Contains(got, want) {
			t.Errorf("missing %q in %s", want, got)
		}
	}
	// claude brings its own tools: ev's are never advertised.
	for _, ev := range []string{"skill tool", "call plan", "background processes"} {
		if strings.Contains(got, ev) {
			t.Errorf("advertises %q", ev)
		}
	}
	plain := instructions(event.Session{ID: "session-id", Cwd: "/p"})
	for _, want := range []string{"Working directory: /p", "inside the ev harness", "session-id", "not available in this runtime"} {
		if !strings.Contains(plain, want) {
			t.Errorf("missing %q in plain instructions: %s", want, plain)
		}
	}
}
