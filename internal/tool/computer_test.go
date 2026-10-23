package tool

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/computer"
	"github.com/cirocosta/ev/internal/llm"
)

func TestComputerRegistrationAndEffects(t *testing.T) {
	s, _ := newSet(t)
	if _, ok := s.find("computer"); !ok {
		t.Fatal("computer not registered")
	}
	for _, tt := range []struct {
		args   string
		effect bool
	}{
		{`{"action":"diagnostics"}`, false},
		{`{"action":"windows"}`, false},
		{`{"action":"screenshot","window":"opaque"}`, false},
		{`{"action":"focus","window":"opaque"}`, true},
		{`{"action":"move","window":"opaque","x":0,"y":0}`, true},
		{`{"action":"click","window":"opaque","x":1,"y":2,"button":"right","count":2}`, true},
		{`{"action":"drag","window":"opaque","x":1,"y":2,"to_x":3,"to_y":4}`, true},
		{`{"action":"scroll","window":"opaque","x":1,"y":2,"direction":"down"}`, true},
		{`{"action":"press","window":"opaque","key":"Cmd+Shift+p"}`, true},
		{`{"action":"type","window":"opaque","text":"private-password"}`, true},
		{`{"action":"bounds","window":"opaque","screen_x":0,"screen_y":0,"width":800,"height":600}`, true},
	} {
		t.Run(tt.args, func(t *testing.T) {
			c := llm.ToolCall{Name: "computer", Arguments: json.RawMessage(tt.args)}
			effect := s.Effect(c)
			if (effect != "") != tt.effect {
				t.Fatalf("effect=%q, want mutation=%v", effect, tt.effect)
			}
			if strings.Contains(effect, "private-password") {
				t.Fatal("typed text leaked into effect")
			}
			if s.ReadKey(c) != "" {
				t.Fatal("computer calls must stay serial")
			}
		})
	}
}

func TestComputerInvalidArgumentsHaveNoEffect(t *testing.T) {
	s, _ := newSet(t)
	for _, args := range []string{
		`{"action":"focus"}`, `{"action":"focus","window":"opaque","text":"private-password"}`,
		`{"action":"click","window":"opaque","x":1}`, `{"action":"click","window":"opaque","x":1,"y":2,"count":3}`,
		`{"action":"scroll","window":"opaque","x":1,"y":2,"direction":"down","amount":2001}`,
		`{"action":"press","window":"opaque","key":"not-a-key"}`, `{"action":"windows","unknown":true}`,
		`{"action":"type","window":"opaque","text":` + string(mustJSON(t, strings.Repeat("x", 4097))) + `}`,
	} {
		t.Run(args, func(t *testing.T) {
			c := llm.ToolCall{Name: "computer", Arguments: json.RawMessage(args)}
			if effect := s.Effect(c); effect != "" {
				t.Fatalf("invalid effect=%q", effect)
			}
			result := s.Run(context.Background(), c)
			if !result.Failed || strings.Contains(result.Text, "native session owner") {
				t.Fatalf("invalid arguments reached owner check: %+v", result)
			}
		})
	}
}

func mustJSON(t *testing.T, value string) []byte {
	t.Helper()
	data, err := json.Marshal(value)
	if err != nil {
		t.Fatal(err)
	}
	return data
}

func TestComputerRequiresNativeOwnerAndScreenshotStore(t *testing.T) {
	for _, tt := range []struct {
		call       Call
		args, want string
	}{
		{Call{}, `{"action":"windows"}`, "native session owner"},
		{Call{Computer: new(computer.Computer)}, `{"action":"screenshot","window":"opaque"}`, "blob store"},
		{Call{PutBlob: func([]byte) (llm.Attachment, error) { t.Fatal("unexpected blob write"); return llm.Attachment{}, nil }}, `{"action":"screenshot","window":"opaque"}`, "native session owner"},
	} {
		_, err := runComputer(WithCall(context.Background(), tt.call), json.RawMessage(tt.args))
		if err == nil || !strings.Contains(err.Error(), tt.want) {
			t.Fatalf("error=%v, want %q", err, tt.want)
		}
	}
}

func TestComputerScreenshotBlob(t *testing.T) {
	calls := 0
	call := Call{PutBlob: func(data []byte) (llm.Attachment, error) {
		calls++
		if string(data) != "png" {
			t.Fatalf("image=%q", data)
		}
		return llm.Attachment{Ref: "digest", Mime: "image/png", Width: 800, Height: 600}, nil
	}}
	result, err := computerResult(call, computer.Observation{Text: "window", Image: []byte("png")})
	if err != nil || calls != 1 || len(result.Attachments) != 1 {
		t.Fatalf("result=%+v calls=%d error=%v", result, calls, err)
	}
	a := result.Attachments[0]
	if a.Ref != "digest" || a.Name != "Computer screenshot" || a.Mime != "image/png" ||
		a.Width != 800 ||
		a.Height != 600 {
		t.Fatalf("attachment=%+v", a)
	}
	failure := errors.New("disk full")
	_, err = computerResult(
		Call{PutBlob: func([]byte) (llm.Attachment, error) { return llm.Attachment{}, failure }},
		computer.Observation{Image: []byte("png")},
	)
	if !errors.Is(err, failure) {
		t.Fatalf("blob failure=%v", err)
	}
	if _, err = computerResult(Call{}, computer.Observation{Image: []byte("png")}); err == nil {
		t.Fatal("missing store accepted")
	}
	result, err = computerResult(Call{}, computer.Observation{Text: "no image"})
	if err != nil || result.Text != "no image" || len(result.Attachments) != 0 {
		t.Fatalf("text result=%+v error=%v", result, err)
	}
}
