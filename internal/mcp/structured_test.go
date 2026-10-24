package mcp

import (
	"context"
	"encoding/json"
	"testing"
)

func TestCallStructuredPreservesNativeProjection(t *testing.T) {
	m, _, _, calls := runtimeFixture(t)
	ctx := context.Background()
	spec, err := m.Select(ctx, "fixture", "echo")
	if err != nil {
		t.Fatal(err)
	}
	m.Definitions()
	text, failed, data, err := m.CallStructured(ctx, spec.Name, json.RawMessage(`{}`))
	if err != nil || failed || text != "effect\n{\"ok\":true}" || string(data) != `{"ok":true}` {
		t.Fatalf("text=%q failed=%v data=%s err=%v", text, failed, data, err)
	}
	native, nativeFailed, err := m.Call(ctx, spec.Name, json.RawMessage(`{}`))
	if err != nil || native != text || nativeFailed != failed || calls.Load() != 2 {
		t.Fatalf("native changed: %q %v %v calls=%d", native, nativeFailed, err, calls.Load())
	}
}
