package tool

import (
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/sdk/go/presentation"
)

// CallHint summarizes the arguments of a call in one line.
func CallHint(call llm.ToolCall) string {
	return presentation.CallHint(call)
}
