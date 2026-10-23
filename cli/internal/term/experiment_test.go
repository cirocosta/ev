package term

import (
	"testing"

	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/sdk/go/event"
	llm "github.com/cirocosta/ev/sdk/go/message"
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
