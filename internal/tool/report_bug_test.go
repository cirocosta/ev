package tool

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

func TestReportBugPermissionsAndStrictInput(t *testing.T) {
	calls := 0
	set := (&Set{}).Reporting(func(context.Context, BugReportInput) (event.BugStatus, error) {
		calls++
		return event.BugStatus{Status: "queued"}, nil
	})
	report := llm.ToolCall{
		Name: "report_bug",
		Arguments: []byte(
			`{"summary":"ev lost output","expected":"retain output","actual":"empty"}`,
		),
	}
	status := llm.ToolCall{
		Name:      "report_bug",
		Arguments: []byte(`{"action":"status","report_id":"11111111111111111111111111111111"}`),
	}
	if set.Effect(report) == "" || set.ReadKey(report) != "" || set.Effect(status) != "" ||
		set.ReadKey(status) != IndependentRead {
		t.Fatal("permission boundary is wrong")
	}
	for _, args := range []string{"null", "{}", string(report.Arguments) + "{}", strings.Replace(string(report.Arguments), `"actual":"empty"`, `"actual":"empty","session_id":"other"`, 1), `{"action":"status"}`, strings.Repeat(" ", 16<<10) + string(report.Arguments)} {
		if result := set.Run(
			t.Context(),
			llm.ToolCall{Name: "report_bug", Arguments: []byte(args)},
		); !result.Failed {
			t.Fatalf("accepted invalid input: %q", args)
		}
	}
	if calls != 0 {
		t.Fatal("invalid arguments reached callback")
	}
	if result := set.Run(t.Context(), report); result.Failed || !json.Valid([]byte(result.Text)) {
		t.Fatalf("result=%+v", result)
	}
	for _, s := range set.Specs() {
		if !json.Valid(s.Parameters) {
			t.Fatal("invalid schema")
		}
	}
}
