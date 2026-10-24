package agent

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	sdk "github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/shell"
	"github.com/cirocosta/ev/internal/tool"
)

type codeHost struct {
	host
	deny       bool
	pending    bool
	failAt     int
	cancel     context.CancelFunc
	steerAfter bool
	denyAfter  bool
}

func (h *codeHost) PendingSteer() bool { return h.pending }

func (h *codeHost) Approve(
	context.Context,
	llm.ToolCall,
	string,
) (bool, error) {
	return !h.deny, nil
}

func (h *codeHost) Record(m event.Message) error {
	if h.failAt > 0 && len(h.records)+1 == h.failAt {
		return errors.New("audit unavailable")
	}
	h.records = append(h.records, m)
	if m.ParentCall != "" && m.Role == llm.Tool && h.denyAfter {
		h.deny = true
	}
	if m.ParentCall == "" {
		h.messages = append(h.messages, m.Message)
	}
	if m.ParentCall != "" && m.Role == llm.Tool && h.steerAfter {
		h.pending = true
	}
	if m.ParentCall != "" && m.Role == llm.Tool && h.cancel != nil {
		h.cancel()
	}
	return nil
}

func codeCall(source string) llm.ToolCall {
	args, _ := json.Marshal(map[string]string{"source": source})
	return llm.ToolCall{ID: "outer", Name: tool.CodeModeTool, Arguments: args}
}

func codeLoop(t *testing.T) (*Loop, string) {
	t.Helper()
	dir := t.TempDir()
	return &Loop{Tools: tool.New(dir, shell.New(os.Environ()), nil)}, dir
}

func TestCodeModeStructuredReadAndDiagnostics(t *testing.T) {
	l, dir := codeLoop(t)
	if err := os.WriteFile(filepath.Join(dir, "rows.json"), []byte(`[1,2,3]`), 0o600); err != nil {
		t.Fatal(err)
	}
	source := `(let r (call "read_file" (object "path" "rows.json")) (len (json (get (get r "data") "content"))))`
	o, err := l.codeMode(t.Context(), &codeHost{}, codeCall(source))
	if err != nil || o.failed || o.text != "3" {
		t.Fatalf("structured read: %+v %v", o, err)
	}
	o, err = l.codeMode(t.Context(), &codeHost{}, codeCall("\n(/ 1 0)"))
	if err != nil || !o.failed || !strings.Contains(o.text, "2:1: division by zero") {
		t.Fatalf("missing repair diagnostic: %+v %v", o, err)
	}
}

func TestCodeModeRejectsOversizedFinalJSON(t *testing.T) {
	l, dir := codeLoop(t)
	if err := os.WriteFile(
		filepath.Join(dir, "large"),
		[]byte(strings.Repeat("x", 100000)),
		0o600,
	); err != nil {
		t.Fatal(err)
	}
	source := `(get (get (call "read_file" (object "path" "large")) "data") "content")`
	o, err := l.codeMode(t.Context(), &codeHost{}, codeCall(source))
	if err != nil || !o.failed || !strings.Contains(o.text, "final result exceeds 64 KiB") {
		t.Fatalf("oversized JSON was silently truncated: %+v %v", o, err)
	}
}

func TestCodeModePreservesDenialReason(t *testing.T) {
	l, _ := codeLoop(t)
	o, err := l.codeMode(
		t.Context(),
		&codeHost{deny: true},
		codeCall(`(call "write_file" (object "path" "file" "content" "no"))`),
	)
	if err != nil || !o.failed || !strings.Contains(o.text, deniedActionResult) {
		t.Fatalf("human denial was hidden from the model: %+v %v", o, err)
	}
}

func TestCodeModeDiagnosticsDoNotExposeIntermediateValues(t *testing.T) {
	const secret = "901-private-intermediate-value-4739"
	for name, body := range map[string]string{
		"missing key":   `(get (object) value)`,
		"duplicate key": `(object value 1 value 2)`,
		"unknown tool":  `(call value (object))`,
		"invalid JSON":  `(json value)`,
	} {
		t.Run(name, func(t *testing.T) {
			l, dir := codeLoop(t)
			if err := os.WriteFile(
				filepath.Join(dir, "private.txt"),
				[]byte(secret),
				0o600,
			); err != nil {
				t.Fatal(err)
			}
			source := `(let r (call "read_file" (object "path" "private.txt")) (let value (get (get r "data") "content") ` + body + `))`
			call := codeCall(source)
			l.Provider = &scripted{answers: []func(llm.Request) (llm.Response, error){
				func(llm.Request) (llm.Response, error) {
					return llm.Response{
						Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}},
					}, nil
				},
				func(r llm.Request) (llm.Response, error) {
					data, err := json.Marshal(r.Messages)
					if err != nil || strings.Contains(string(data), secret) {
						t.Fatalf("intermediate value reached provider: %s (%v)", data, err)
					}
					return llm.Response{
						Message: llm.Message{Role: llm.Assistant, Text: "done"},
					}, nil
				},
			}}
			h := &codeHost{}
			if _, err := l.Run(t.Context(), h); err != nil {
				t.Fatal(err)
			}
			if !strings.Contains(h.records[2].Text, secret) || !h.records[3].Failed {
				t.Fatal(
					"test did not retain a private nested audit followed by a failed outer result",
				)
			}
		})
	}
}

func TestCodeModeFullLoop(t *testing.T) {
	l, dir := codeLoop(t)
	call := codeCall(
		`(do (call "write_file" (object "path" "sample" "content" "hello")) (get (call "read_file" (object "path" "sample")) "text"))`,
	)
	p := &scripted{answers: []func(llm.Request) (llm.Response, error){
		func(llm.Request) (llm.Response, error) {
			return llm.Response{
				Message: llm.Message{Role: llm.Assistant, ToolCalls: []llm.ToolCall{call}},
			}, nil
		},
		func(r llm.Request) (llm.Response, error) {
			if len(r.Messages) != 2 {
				t.Errorf("nested audit leaked into context: %+v", r.Messages)
			}
			return llm.Response{Message: llm.Message{Role: llm.Assistant, Text: "done"}}, nil
		},
	}}
	l.Provider = p
	h := &codeHost{}
	if _, err := l.Run(t.Context(), h); err != nil {
		t.Fatal(err)
	}
	b, err := os.ReadFile(filepath.Join(dir, "sample"))
	if err != nil || string(b) != "hello" {
		t.Fatalf("read %q: %v", b, err)
	}
	if len(h.records) != 7 {
		t.Fatalf("records=%+v", h.records)
	}
	if h.records[1].ParentCall != "outer" || h.records[2].Run == nil ||
		h.records[3].ToolCalls[0].ID == h.records[1].ToolCalls[0].ID {
		t.Fatalf("bad audit: %+v", h.records)
	}
}

func TestCodeModeStopsOnDenialAndInvalidCode(t *testing.T) {
	for _, tc := range []struct {
		name, source string
		deny         bool
		nested       int
	}{
		{"denied", `(do (call "write_file" (object "path" "sample" "content" "bad")) (call "read_file" (object "path" "sample")))`, true, 2},
		{"invalid", `(do (call "write_file" (object "path" "sample" "content" "bad")) (unknown))`, false, 0},
		{"recursive", `(call "codemode" (object "source" "1"))`, false, 0},
		{"unknown", `(call "missing" (object))`, false, 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			l, dir := codeLoop(t)
			h := &codeHost{deny: tc.deny}
			o, err := l.codeMode(t.Context(), h, codeCall(tc.source))
			if err != nil || !o.failed {
				t.Fatalf("%+v %v", o, err)
			}
			if len(h.records) != tc.nested {
				t.Fatalf("audit: %+v", h.records)
			}
			if _, err := os.Stat(filepath.Join(dir, "sample")); !os.IsNotExist(err) {
				t.Fatalf("unexpected effect: %v", err)
			}
		})
	}
}

func TestCodeModeInterruptionsAndAuditFailure(t *testing.T) {
	for _, name := range []string{"steering", "cancel", "intent failure", "result failure"} {
		t.Run(name, func(t *testing.T) {
			l, dir := codeLoop(t)
			h := &codeHost{}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			switch name {
			case "steering":
				h.pending = true
			case "cancel":
				h.cancel = cancel
			case "intent failure":
				h.failAt = 1
			case "result failure":
				h.failAt = 2
			}
			call := codeCall(
				`(do (call "write_file" (object "path" "first" "content" "ok")) (call "write_file" (object "path" "second" "content" "bad")))`,
			)
			_, err := l.execute(ctx, h, &turn{}, []llm.ToolCall{call})
			if strings.Contains(name, "failure") &&
				(err == nil || !strings.Contains(err.Error(), "audit unavailable")) {
				t.Fatalf("fatal not propagated: %v", err)
			}
			if name == "cancel" && !errors.Is(err, context.Canceled) {
				t.Fatalf("cancel=%v", err)
			}
			if name == "cancel" && (len(h.records) != 3 || h.records[1].Run == nil) {
				t.Fatalf("lost completed result: %+v", h.records)
			}
			if _, err := os.Stat(filepath.Join(dir, "second")); !os.IsNotExist(err) {
				t.Fatalf("second effect: %v", err)
			}
		})
	}
}

func TestCodeModeStrictArguments(t *testing.T) {
	for _, args := range []string{`{}`, `null`, `{"source":null}`, `{"source":"1","extra":1}`, `{"source":"1"} {}`} {
		if _, err := tool.DecodeCodeMode(json.RawMessage(args)); err == nil {
			t.Errorf("accepted %s", args)
		}
	}
}

func TestCodeModeSteeringBetweenCalls(t *testing.T) {
	l, dir := codeLoop(t)
	h := &codeHost{steerAfter: true}
	o, err := l.codeMode(
		t.Context(),
		h,
		codeCall(
			`(do (call "write_file" (object "path" "first" "content" "ok")) (call "write_file" (object "path" "second" "content" "bad")))`,
		),
	)
	if err != nil || !o.failed || len(h.records) != 2 {
		t.Fatalf("%+v %v records=%+v", o, err, h.records)
	}
	if _, err := os.Stat(filepath.Join(dir, "second")); !os.IsNotExist(err) {
		t.Fatalf("second effect: %v", err)
	}
}

func TestCodeModeEnvelopeAndAttachmentCaps(t *testing.T) {
	for _, tc := range []struct {
		text string
		data json.RawMessage
		want string
	}{
		{`plain`, nil, `null`}, {`{"n":1}`, nil, `{"n":1}`}, {`presentation`, json.RawMessage(`[1,2]`), `[1,2]`},
	} {
		b, err := codeEnvelope(outcome{text: tc.text, data: tc.data})
		var got struct {
			Data json.RawMessage `json:"data"`
		}
		if err != nil {
			t.Fatal(err)
		}
		if err := json.Unmarshal(b, &got); err != nil {
			t.Fatal(err)
		}
		if string(got.Data) != tc.want {
			t.Fatalf("data=%s want %s", got.Data, tc.want)
		}
	}
	incoming := make([]llm.Attachment, 40)
	for i := range incoming {
		incoming[i].Size = 1
	}
	out, size, dropped := codeAttachments(nil, 0, incoming)
	if len(out) != 32 || size != 32 || dropped != 8 {
		t.Fatalf("attachments=%d bytes=%d", len(out), size)
	}
	out, size, dropped = codeAttachments(
		nil,
		0,
		[]llm.Attachment{{Size: 9 << 20}, {Size: -1}, {Size: 8 << 20}, {Size: 1}},
	)
	if len(out) != 1 || size != 8<<20 || dropped != 3 {
		t.Fatalf("attachments=%d bytes=%d", len(out), size)
	}
}

func TestCodeModePartialEffectsWarning(t *testing.T) {
	for _, name := range []string{"unknown", "denied", "steering", "evaluation", "cancel"} {
		t.Run(name, func(t *testing.T) {
			l, dir := codeLoop(t)
			h := &codeHost{}
			ctx, cancel := context.WithCancel(t.Context())
			defer cancel()
			next := `(call "write_file" (object "path" "second" "content" "bad"))`
			switch name {
			case "unknown":
				next = `(call "missing" (object))`
			case "denied":
				h.denyAfter = true
			case "steering":
				h.steerAfter = true
			case "evaluation":
				next = `(/ 1 0)`
			case "cancel":
				h.cancel = cancel
			}
			o, err := l.codeMode(
				ctx,
				h,
				codeCall(
					`(do (call "write_file" (object "path" "first" "content" "secret-output")) `+next+`)`,
				),
			)
			if err != nil || !o.failed || !strings.Contains(o.text, "completed=1") ||
				!strings.Contains(
					o.text,
					"earlier effects remain; do not blindly repeat whole program",
				) {
				t.Fatalf("outcome=%+v err=%v", o, err)
			}
			if strings.Contains(o.text, "secret-output") {
				t.Fatal("nested output leaked")
			}
			entries, err := os.ReadDir(dir)
			if err != nil || len(entries) != 1 || entries[0].Name() != "first" {
				t.Fatalf("effects=%v err=%v", entries, err)
			}
			b, err := os.ReadFile(filepath.Join(dir, "first"))
			if err != nil || string(b) != "secret-output" {
				t.Fatalf("first=%q err=%v", b, err)
			}
			wantStarted := "started=1"
			if name == "denied" {
				wantStarted = "started=2"
			}
			if !strings.Contains(o.text, wantStarted) {
				t.Fatalf("status=%s", o.text)
			}
		})
	}
}

func TestCodeModeNestedPlanningAndCounts(t *testing.T) {
	for _, withPlan := range []bool{false, true} {
		t.Run(map[bool]string{false: "unplanned", true: "planned"}[withPlan], func(t *testing.T) {
			l, _ := codeLoop(t)
			h := &codeHost{}
			source := `(do `
			if withPlan {
				source += `(call "plan" (object "title" "private plan title" "steps" (list (object "text" "work" "status" "in_progress")))) `
			}
			for range nudgeAfter {
				source += `(call "glob_files" (object "pattern" "*")) `
			}
			source += `1)`
			o, err := l.codeMode(t.Context(), h, codeCall(source))
			if err != nil || o.failed {
				t.Fatalf("%+v %v", o, err)
			}
			state := &turn{}
			outcomes := []outcome{o}
			state.count(h, outcomes)
			want := nudgeAfter + 1
			if withPlan {
				want++
			}
			if state.calls != want || state.nudged == withPlan {
				t.Fatalf("state=%+v", state)
			}
			if strings.Contains(outcomes[0].text, "private plan title") {
				t.Fatal("plan leaked")
			}
			// the fake host omits nested audits from Conversation; remember the plan across batches.
			state.count(h, []outcome{{text: "next"}})
			if withPlan && state.nudged {
				t.Fatal("forgot nested plan")
			}
		})
	}
}

type codePlanHost struct {
	codeHost
	hasPlan bool
}

func (h *codePlanHost) HasPlan() bool { return h.hasPlan }
func TestCodeModePlanSignal(t *testing.T) {
	h := &codePlanHost{hasPlan: true}
	state := &turn{calls: nudgeAfter}
	state.count(h, []outcome{{text: "result"}})
	if state.nudged {
		t.Fatal("ignored durable plan signal")
	}
}

func TestCodeModeAttachmentOmissionNotice(t *testing.T) {
	for _, text := range []string{`{"result":1}`, codeFailure(2, 1, "fixture")} {
		if got := codeAttachmentNotice(text, 0); got != text {
			t.Fatalf("normal output changed: %s", got)
		}
		for _, incoming := range [][]llm.Attachment{make([]llm.Attachment, 33), {{Size: 9 << 20}}} {
			_, _, dropped := codeAttachments(nil, 0, incoming)
			got := codeAttachmentNotice(text, dropped)
			if !strings.Contains(got, "omitted 1 attachments") || !strings.HasPrefix(got, text) {
				t.Fatalf("notice=%s", got)
			}
		}
	}
}

func TestCodeModeMCPPendingSelection(t *testing.T) {
	var calls atomic.Int32
	server := sdk.NewServer(&sdk.Implementation{Name: "fixture", Version: "1"}, nil)
	server.AddTool(
		&sdk.Tool{Name: "echo", InputSchema: json.RawMessage(`{"type":"object"}`)},
		func(context.Context, *sdk.CallToolRequest) (*sdk.CallToolResult, error) {
			calls.Add(1)
			return &sdk.CallToolResult{}, nil
		},
	)
	httpServer := httptest.NewServer(
		sdk.NewStreamableHTTPHandler(func(*http.Request) *sdk.Server { return server }, nil),
	)
	t.Cleanup(httpServer.Close)
	config := mcp.Config{ProfileDir: t.TempDir(), Workspace: t.TempDir()}
	if err := config.Save(
		t.Context(),
		"fixture",
		mcp.Server{Transport: "http", URL: httpServer.URL},
	); err != nil {
		t.Fatal(err)
	}
	manager, err := mcp.Open(t.Context(), config, os.Environ(), os.Getenv)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := manager.Close(); err != nil {
			t.Error(err)
		}
	})
	l, _ := codeLoop(t)
	l.Tools = l.Tools.WithMCP(manager)
	spec, err := manager.Select(t.Context(), "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	h := &codeHost{}
	source := fmt.Sprintf(`(call %q (object))`, spec.Name)
	o, err := l.codeMode(t.Context(), h, codeCall(source))
	if err != nil || !o.failed || len(h.records) != 0 || calls.Load() != 0 {
		t.Fatalf("pending executed: %+v %v records=%v calls=%d", o, err, h.records, calls.Load())
	}
	// only advertising on the next model request activates the selection.
	l.Tools.Specs()
	o, err = l.codeMode(t.Context(), h, codeCall(source))
	if err != nil || o.failed || calls.Load() != 1 {
		t.Fatalf("active failed: %+v %v calls=%d", o, err, calls.Load())
	}
	if len(h.records) != 2 || len(h.records[0].MCPCalls) != 1 {
		t.Fatalf("missing nested identity: %+v", h.records)
	}
}
