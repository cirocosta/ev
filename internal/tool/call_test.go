package tool

import (
	"context"
	"testing"
)

func TestCallFromWithoutCallIsZero(t *testing.T) {
	if call := CallFrom(t.Context()); call.ID != "" || call.Session != "" || call.Approve != nil {
		t.Fatalf("call = %+v", call)
	}
}

func TestWithCallKeepsTheOuterCallUnchanged(t *testing.T) {
	outer := WithCall(t.Context(), Call{Session: "s", Dir: "/d"})
	c := CallFrom(outer)
	c.ID = "c1"
	c.Approve = func(context.Context, string) (bool, error) { return true, nil }
	inner := WithCall(outer, c)
	got := CallFrom(inner)
	if got.ID != "c1" || got.Session != "s" || got.Dir != "/d" || got.Approve == nil {
		t.Fatalf("inner call = %+v", got)
	}
	if got := CallFrom(outer); got.ID != "" || got.Approve != nil {
		t.Fatalf("outer call changed: %+v", got)
	}
}
