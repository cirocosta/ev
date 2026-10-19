package claude

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
)

type protocolHost struct {
	transportHost
	text     string
	thinking int
	records  []event.Message
	approve  func(context.Context, llm.ToolCall, string) (bool, error)
}

func (h *protocolHost) Text(s string)   { h.text += s }
func (h *protocolHost) Thinking()       { h.thinking++ }
func (h *protocolHost) Activity(string) {}

func (h *protocolHost) Record(
	m event.Message,
) error {
	h.records = append(h.records, m)
	return nil
}

func (h *protocolHost) Approve(c context.Context, t llm.ToolCall, r string) (bool, error) {
	return h.approve(c, t, r)
}

func feed(t *testing.T, p *protocol, s string) {
	t.Helper()
	if _, _, err := p.consume(context.Background(), []byte(s)); err != nil {
		t.Fatal(err)
	}
}

func TestProtocolRecords(t *testing.T) {
	h := &protocolHost{}
	p := &protocol{host: h}
	feed(t, p, `{"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}`)
	feed(t, p, `{"type":"stream_event","event":{"delta":{"type":"thinking_delta"}}}`)
	feed(t, p, `{"type":"stream_event","event":{"delta":{"type":"text_delta","text":"hi"}}}`)
	frames := []string{
		`{"type":"assistant","uuid":"text-envelope","message":{"id":"m","content":[{"type":"text","text":"hi"}]}}`,
		`{"type":"assistant","message":{"id":"m","content":[{"type":"tool_use","id":"c","name":"Bash","input":{"command":"pwd"}}]}}`,
		`{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","content":[{"type":"text","text":"ok"}],"is_error":true}]}}`,
	}
	for _, f := range frames {
		feed(t, p, f)
		feed(t, p, f)
	}
	feed(
		t,
		p,
		`{"type":"assistant","parent_tool_use_id":"sub","message":{"content":[{"type":"text","text":"secret"}]}}`,
	)
	feed(
		t,
		p,
		`{"type":"user","parent_tool_use_id":"sub","message":{"content":[{"type":"tool_result","tool_use_id":"child","content":"secret"}]}}`,
	)
	feed(
		t,
		p,
		`{"type":"stream_event","parent_tool_use_id":"sub","event":{"delta":{"type":"text_delta","text":"secret"}}}`,
	)
	if h.text != "hi" || h.thinking != 1 || len(h.records) != 3 {
		t.Fatalf("host: %+v", h)
	}
	if h.records[2].Text != "ok" || !h.records[2].Failed {
		t.Fatal(h.records[2])
	}
	feed(
		t,
		p,
		`{"type":"assistant","message":{"id":"n","content":[{"type":"text","text":"fallback"}]}}`,
	)
	if h.text != "hifallback" {
		t.Fatal(h.text)
	}
}

const approvalFrame = `{"type":"control_request","request_id":"r","request":{"subtype":"hook_callback","callback_id":"ev-before-tool","tool_use_id":"c","input":{"hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"pwd"}}}}`

func TestProtocolPermissions(t *testing.T) {
	h := &protocolHost{approve: func(_ context.Context, c llm.ToolCall, r string) (bool, error) {
		if c.ID != "c" || c.Name != "Bash" || r == "" {
			t.Fatalf("call %+v reason %q", c, r)
		}
		return true, nil
	}}
	var replies []string
	p := &protocol{
		host: h,
		send: func(v any) error { b, _ := json.Marshal(v); replies = append(replies, string(b)); return nil },
	}
	permission := `{"type":"control_request","request_id":"permission","request":{"subtype":"can_use_tool","tool_use_id":"c","tool_name":"Bash","input":{"command":"pwd"}}}`
	feed(t, p, permission)
	feed(t, p, approvalFrame)
	feed(t, p, permission)
	feed(t, p, strings.Replace(permission, "pwd", "rm -rf /", 1))
	for i, want := range []string{`"behavior":"deny"`, `"permissionDecision":"allow"`, `"behavior":"allow"`, `"behavior":"deny"`} {
		if !strings.Contains(replies[i], want) {
			t.Fatal(replies[i])
		}
	}
}

func TestProtocolCancellation(t *testing.T) {
	for _, early := range []bool{true, false} {
		t.Run(map[bool]string{true: "early", false: "active"}[early], func(t *testing.T) {
			started := make(chan struct{})
			done := make(chan error, 1)
			h := &protocolHost{
				approve: func(ctx context.Context, _ llm.ToolCall, _ string) (bool, error) {
					close(started)
					<-ctx.Done()
					return true, nil
				},
			}
			var reply string
			p := &protocol{
				host: h,
				send: func(v any) error { b, _ := json.Marshal(v); reply = string(b); return nil },
			}
			if early {
				p.cancel("r")
			}
			go func() { _, _, err := p.consume(context.Background(), []byte(approvalFrame)); done <- err }()
			if !early {
				select {
				case <-started:
				case <-time.After(time.Second):
					t.Fatal("approval not started")
				}
				p.cancel("r")
			}
			select {
			case err := <-done:
				if err != nil {
					t.Fatal(err)
				}
			case <-time.After(time.Second):
				t.Fatal("approval not canceled")
			}
			if !strings.Contains(reply, `"permissionDecision":"deny"`) {
				t.Fatal(reply)
			}
		})
	}
}

func TestProtocolResult(t *testing.T) {
	p := &protocol{}
	done, u, err := p.consume(
		context.Background(),
		[]byte(
			`{"type":"result","subtype":"success","usage":{"input_tokens":2,"cache_read_input_tokens":3,"cache_creation_input_tokens":4,"output_tokens":5}}`,
		),
	)
	if !done || err != nil || u.InputTokens != 9 || u.OutputTokens != 5 ||
		u.CachedInputTokens != 3 {
		t.Fatalf("%v %+v %v", done, u, err)
	}
	_, u, err = p.consume(
		context.Background(),
		[]byte(`{"type":"result","subtype":"success","usage":{"input_tokens":100}}`),
	)
	if u.InputTokens != 0 || err != nil {
		t.Fatal(u, err)
	}
	p = &protocol{}
	_, _, err = p.consume(
		context.Background(),
		[]byte(`{"type":"result","is_error":true,"errors":["SECRET"]}`),
	)
	if err == nil || strings.Contains(err.Error(), "SECRET") ||
		!strings.Contains(err.Error(), "auth status") {
		t.Fatal(err)
	}
	p = &protocol{}
	_, _, err = p.consume(
		context.Background(),
		[]byte(
			`{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Prompt is too long"}`,
		),
	)
	if err == nil || !strings.Contains(err.Error(), "error_during_execution") ||
		!strings.Contains(err.Error(), "Prompt is too long") {
		t.Fatal(err)
	}
}

func TestProtocolTextBlockIdentity(t *testing.T) {
	for _, split := range []bool{false, true} {
		t.Run(
			map[bool]string{false: "one_envelope", true: "separate_envelopes"}[split],
			func(t *testing.T) {
				h := &protocolHost{}
				p := &protocol{host: h}
				feed(
					t,
					p,
					`{"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}`,
				)
				feed(
					t,
					p,
					`{"type":"stream_event","event":{"index":0,"delta":{"type":"text_delta","text":"same"}}}`,
				)
				feed(
					t,
					p,
					`{"type":"stream_event","event":{"index":1,"delta":{"type":"text_delta","text":"sa"}}}`,
				)
				frames := []string{
					`{"type":"assistant","uuid":"a","message":{"id":"m","content":[{"type":"text","text":"same"},{"type":"text","text":"same"}]}}`,
				}
				if split {
					frames = []string{
						`{"type":"assistant","uuid":"a","message":{"id":"m","content":[{"type":"text","text":"same"}]}}`,
						`{"type":"assistant","uuid":"b","message":{"id":"m","content":[{"type":"text","text":"same"}]}}`,
					}
				}
				for _, frame := range frames {
					feed(t, p, frame)
					feed(t, p, frame)
				}
				if h.text != "samesame" || len(h.records) != 2 {
					t.Fatalf("text %q records %+v", h.text, h.records)
				}
			},
		)
	}
}

func TestProtocolApprovalErrors(t *testing.T) {
	failure := errors.New("record approval failed")
	for _, tc := range []struct {
		name  string
		allow bool
		err   error
		want  error
	}{
		{"host_failure", true, failure, failure},
		{"explicit_denial", false, nil, nil},
		{"canceled_callback", false, context.Canceled, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			h := &protocolHost{
				approve: func(context.Context, llm.ToolCall, string) (bool, error) { return tc.allow, tc.err },
			}
			var reply string
			p := &protocol{
				host: h,
				send: func(v any) error { b, _ := json.Marshal(v); reply = string(b); return nil },
			}
			_, _, err := p.consume(context.Background(), []byte(approvalFrame))
			if !errors.Is(err, tc.want) {
				t.Fatalf("error %v, want %v", err, tc.want)
			}
			if tc.want != nil {
				if reply != "" {
					t.Fatalf("unexpected reply %s", reply)
				}
				return
			}
			if !strings.Contains(reply, `"permissionDecision":"deny"`) {
				t.Fatal(reply)
			}
		})
	}
}

func TestProtocolTextAfterThinking(t *testing.T) {
	h := &protocolHost{}
	p := &protocol{host: h}
	feed(t, p, `{"type":"stream_event","event":{"type":"message_start","message":{"id":"m"}}}`)
	feed(
		t,
		p,
		`{"type":"stream_event","event":{"index":1,"delta":{"type":"text_delta","text":"hi"}}}`,
	)
	feed(
		t,
		p,
		`{"type":"assistant","uuid":"thinking","message":{"id":"m","content":[{"type":"thinking"}]}}`,
	)
	feed(
		t,
		p,
		`{"type":"assistant","uuid":"text","message":{"id":"m","content":[{"type":"text","text":"hi there"}]}}`,
	)
	if h.text != "hi there" || len(h.records) != 1 {
		t.Fatalf("text %q records %+v", h.text, h.records)
	}
}

func TestProtocolDeniesNativeSubagents(t *testing.T) {
	for _, tc := range []struct {
		name, tool, agent, parent string
	}{
		{name: "Agent", tool: "Agent"},
		{name: "Task", tool: "Task"},
		{name: "attributed_callback", tool: "Bash", agent: "child"},
		{name: "parent_frame", tool: "Bash", agent: "child", parent: "parent"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			approvals := 0
			h := &protocolHost{approve: func(context.Context, llm.ToolCall, string) (bool, error) {
				approvals++
				return true, nil // full-access hosts must not bypass this boundary
			}}
			var replies []string
			p := &protocol{
				host: h,
				send: func(v any) error {
					b, err := json.Marshal(v)
					replies = append(replies, string(b))
					return err
				},
			}
			frame := strings.Replace(
				approvalFrame,
				`"tool_name":"Bash"`,
				`"tool_name":"`+tc.tool+`"`,
				1,
			)
			frame = strings.Replace(
				frame,
				`"hook_event_name":"PreToolUse"`,
				`"agent_id":"`+tc.agent+`","hook_event_name":"PreToolUse"`,
				1,
			)
			frame = strings.Replace(
				frame,
				`"type":"control_request"`,
				`"type":"control_request","parent_tool_use_id":"`+tc.parent+`"`,
				1,
			)
			feed(t, p, frame)
			if approvals != 0 {
				t.Errorf("Host.Approve called %d times", approvals)
			}
			if len(replies) != 1 || !strings.Contains(replies[0], `"permissionDecision":"deny"`) ||
				!strings.Contains(replies[0], `"request_id":"r"`) {
				t.Fatalf("expected deny reply for r, got %v", replies)
			}
			if len(p.approved) != 0 {
				t.Fatalf("subagent call approved: %+v", p.approved)
			}
		})
	}
}
