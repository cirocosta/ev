package tool

import (
	"testing"
)

func TestCallFromWithoutCallIsZero(t *testing.T) {
	if call := CallFrom(t.Context()); call.ID != "" || call.Session != "" || call.Approve != nil {
		t.Fatalf("call = %+v", call)
	}
}
