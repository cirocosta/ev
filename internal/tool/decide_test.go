package tool

import (
	"context"
	"encoding/json"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/typesafe"
)

const decideArgs = `{"state":"tests passed","questions":[{"id":"ready","type":"noul","instructions":"All required tests ran."}]}`

func TestDecideValidatesBeforeCallback(t *testing.T) {
	calls := 0
	set := (&Set{}).Deciding(
		func(ctx context.Context, _ typesafe.Request) (typesafe.Response, error) {
			calls++
			if _, ok := ctx.Deadline(); !ok {
				t.Error("missing deadline")
			}
			return typesafe.Response{Model: typesafe.Model}, nil
		},
	)
	for _, args := range []string{"null", "{}", decideArgs + `{}`, strings.Replace(decideArgs, `"state":`, `"extra":true,"state":`, 1), strings.Replace(decideArgs, `"type":"noul"`, `"type":"noul","endpoint":"https://example.com"`, 1), strings.Repeat(" ", 64<<10) + decideArgs} {
		if result := set.Run(
			t.Context(),
			llm.ToolCall{Name: "decide", Arguments: []byte(args)},
		); !result.Failed {
			t.Fatalf("accepted invalid arguments: %s", args)
		}
	}
	if calls != 0 {
		t.Fatalf("invalid input reached callback %d times", calls)
	}
	result := set.Run(t.Context(), llm.ToolCall{Name: "decide", Arguments: []byte(decideArgs)})
	if result.Failed || !json.Valid([]byte(result.Text)) || calls != 1 {
		t.Fatalf("result=%+v calls=%d", result, calls)
	}
}

func TestDecideNeverClipsJSON(t *testing.T) {
	set := (&Set{}).Deciding(func(context.Context, typesafe.Request) (typesafe.Response, error) {
		return typesafe.Response{Model: strings.Repeat("x", maxOutput)}, nil
	})
	result := set.Run(t.Context(), llm.ToolCall{Name: "decide", Arguments: []byte(decideArgs)})
	if !result.Failed || strings.Contains(result.Text, "bytes omitted") {
		t.Fatalf("result=%+v", result)
	}
}
