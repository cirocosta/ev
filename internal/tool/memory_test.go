package tool

import (
	"context"
	"encoding/json"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
)

func runMemory(t *testing.T, set *Set, call Call, args string) Result {
	t.Helper()
	ctx := WithCall(context.Background(), call)
	return set.Run(ctx, llm.ToolCall{ID: "c1", Name: MemoryTool, Arguments: json.RawMessage(args)})
}

// TestMemoryToolChecksWhatItStores refuses secrets, a project level
// outside a checkout, and an unknown id, and finds what it stored.
func TestMemoryToolChecksWhatItStores(t *testing.T) {
	store, err := memory.Open(filepath.Join(t.TempDir(), "memory"), "mac")
	if err != nil {
		t.Fatal(err)
	}
	set := (&Set{}).Remembering(store)
	var session []event.Fact
	call := Call{
		Session: "s1", Turn: "t1", ID: "c1", Dir: t.TempDir(),
		SessionFacts: func() []event.Fact { return session },
	}
	for args, want := range map[string]string{
		`{"action":"add","level":"machine","text":"key AKIAIOSFODNN7EXAMPLE"}`: "never store secrets",
		`{"action":"add","level":"project","text":"Use make."}`:                "no project memory",
		`{"action":"update","id":"m0123456789","text":"x"}`:                    "no fact m0123456789",
		`{"action":"recall"}`: "not add, update, forget, or search",
	} {
		if r := runMemory(t, set, call, args); !r.Failed || !strings.Contains(r.Text, want) {
			t.Errorf("%s = %+v, want a failure with %q", args, r, want)
		}
	}
	r := runMemory(
		t,
		set,
		call,
		`{"action":"add","level":"machine","text":"Builds need Xcode CLT."}`,
	)
	if r.Failed || r.Facts == nil || r.Facts.Memory.Facts[0].Source.Call != "c1" {
		t.Fatalf("add = %+v", r)
	}
	r = runMemory(t, set, call, `{"action":"add","level":"session","text":"Tabs, not spaces."}`)
	if r.Failed {
		t.Fatalf("session add = %+v", r)
	}
	// the log keeps session facts; the session hands them back.
	session = r.Facts.Memory.Facts
	r = runMemory(t, set, call, `{"action":"search","query":"which builds need xcode"}`)
	if r.Failed || !strings.Contains(r.Text, "Xcode CLT") || len(r.Facts.Memory.Facts) != 1 {
		t.Fatalf("search = %+v", r)
	}
	id := session[0].ID
	r = runMemory(t, set, call, `{"action":"forget","id":"`+id+`","reason":"wrong"}`)
	if r.Failed || !r.Facts.Memory.Facts[0].Forgotten {
		t.Fatalf("forget = %+v", r)
	}
}
