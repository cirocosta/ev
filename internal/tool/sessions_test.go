package tool

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
)

func TestSessionToolsUseDistinctOperationsAndSchedulingBoundaries(t *testing.T) {
	var actions []string
	set := newSubagentSet(
		t,
		nil,
	).WithSessions(func(_ context.Context, r SessionRequest) (any, error) {
		actions = append(actions, r.Action)
		return struct {
			Action string `json:"action"`
		}{r.Action}, nil
	})
	id := strings.Repeat("a", 32)
	for _, test := range []struct {
		name, args string
		read       bool
	}{
		{"session_self", `{}`, true},
		{"session_attention", `{}`, true},
		{"session_context", `{}`, true},
		{"session_list", `{}`, false},
		{"session_read", `{"session":"` + id + `"}`, false},
		{"session_send", `{"recipients":[{"session":"` + id + `"}],"key":"k","text":"update"}`, false},
	} {
		call := llm.ToolCall{Name: test.name, Arguments: json.RawMessage(test.args)}
		if (set.ReadKey(call) != "") != test.read {
			t.Fatalf("unsafe scheduling for %s", test.name)
		}
		if out := set.Run(t.Context(), call); out.Failed || !json.Valid([]byte(out.Text)) {
			t.Fatalf("%s: %+v", test.name, out)
		}
	}
	if strings.Join(actions, ",") != "self,attention,context,list,read,send" {
		t.Fatalf("wrong action binding: %v", actions)
	}
	for _, spec := range set.Specs() {
		if !json.Valid(spec.Parameters) {
			t.Fatalf("invalid schema %s", spec.Name)
		}
	}
}

func TestSessionToolsRejectInvalidArgumentsBeforeBackend(t *testing.T) {
	calls := 0
	set := newSubagentSet(
		t,
		nil,
	).WithSessions(func(context.Context, SessionRequest) (any, error) { calls++; return nil, nil })
	for _, test := range []struct{ name, args string }{
		{"session_read", `{"session":"short"}`},
		{"session_read", `{"session":"` + strings.Repeat("a", 32) + `","limit":21}`},
		{"session_send", `{"recipients":[],"key":"k","text":"update"}`},
		{"session_send", `{"recipients":[{"session":"` + strings.Repeat("a", 32) + `"}],"key":"","text":"update"}`},
		{"session_list", `{"scope":"everything"}`},
		{"session_self", `{"action":"send"}`},
	} {
		if out := set.Run(
			t.Context(),
			llm.ToolCall{Name: test.name, Arguments: json.RawMessage(test.args)},
		); !out.Failed {
			t.Fatalf("accepted %s %s", test.name, test.args)
		}
	}
	if calls != 0 {
		t.Fatalf("invalid requests reached backend %d times", calls)
	}
}

func TestSessionSendPartialFailureKeepsEveryReceiptAndSurfacesFailure(t *testing.T) {
	set := newSubagentSet(t, nil).WithSessions(func(context.Context, SessionRequest) (any, error) {
		return SessionSendReply{
			Receipts: []SessionReceipt{{Status: "accepted"}, {Status: "unknown"}},
		}, nil
	})
	args := `{"recipients":[{"session":"` + strings.Repeat(
		"a",
		32,
	) + `"}],"key":"k","text":"update"}`
	out := set.Run(
		t.Context(),
		llm.ToolCall{Name: "session_send", Arguments: json.RawMessage(args)},
	)
	if !out.Failed || !json.Valid([]byte(out.Text)) || !strings.Contains(out.Text, "accepted") ||
		!strings.Contains(out.Text, "unknown") {
		t.Fatalf("partial delivery was hidden: %+v", out)
	}
}

func TestSessionToolNeverReturnsBrokenCappedJSON(t *testing.T) {
	set := newSubagentSet(
		t,
		nil,
	).WithSessions(func(context.Context, SessionRequest) (any, error) { return strings.Repeat("\x00", maxOutput), nil })
	out := set.Run(
		t.Context(),
		llm.ToolCall{Name: "session_self", Arguments: json.RawMessage(`{}`)},
	)
	if !out.Failed || !strings.Contains(out.Text, "encoded bound") {
		t.Fatalf("returned truncated JSON: %+v", out)
	}
}
