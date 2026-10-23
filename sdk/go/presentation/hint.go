package presentation

import (
	"encoding/json"
	"strings"
	"unicode"

	llm "github.com/cirocosta/ev/sdk/go/message"
)

// CallHint summarizes the arguments of a call in one line.
func CallHint(call llm.ToolCall) string {
	var args map[string]any
	if json.Unmarshal(call.Arguments, &args) != nil {
		return ""
	}
	// a subagent's task, after the machine that runs it.
	if task, _ := args["task"].(string); task != "" {
		if machine, _ := args["machine"].(string); machine != "" {
			task = machine + ": " + task
		}
		return hintClip(hintLine(task), 100)
	}
	for _, key := range []string{"command", "path", "pattern", "query", "id", "session"} {
		if value, ok := args[key].(string); ok && value != "" {
			return hintClip(hintLine(value), 100)
		}
	}
	return ""
}

// hintLine drops control runes before folding whitespace, so a carriage
// return cannot split a word the way a space does.
func hintLine(text string) string {
	text = strings.Map(func(r rune) rune {
		if unicode.IsControl(r) && r != '\n' && r != '\t' {
			return -1
		}
		return r
	}, text)
	return strings.Join(strings.Fields(text), " ")
}

func hintClip(text string, n int) string {
	runes := []rune(text)
	if len(runes) <= n {
		return text
	}
	return string(runes[:n]) + "..."
}
