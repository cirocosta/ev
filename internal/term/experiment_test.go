package term

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
)

func TestExperimentDisplaysObservedProcessStatus(t *testing.T) {
	for _, test := range []struct{ text, status string }{
		{`{"id":"sh1","running":true,"exit_code":null}`, "running sh1"},
		{`{"id":"sh1","running":false,"exit_code":7}`, "exit 7"},
	} {
		status, _ := toolStatus(
			llm.ToolCall{Name: tool.ExperimentTool},
			&event.Message{Message: llm.Message{Text: test.text}},
		)
		if status != test.status {
			t.Errorf("status=%q want=%q", status, test.status)
		}
	}
}
