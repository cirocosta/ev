package cli

import (
	"bytes"
	"context"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

const (
	parentID = "4f2e8a1b3c9d00000000000000000000"
	childID  = "9c0d11aa2b3c00000000000000000000"
)

func TestWriteSessionsParent(t *testing.T) {
	parent := &event.Parent{Session: parentID, Machine: "mac", Call: "call-1"}
	rows := []row{
		{"xps", session.Info{ID: childID, Status: session.StatusIdle, Parent: parent}},
		{"mac", session.Info{ID: parentID, Status: session.StatusIdle}},
	}
	var out strings.Builder
	if err := writeSessions(&out, rows); err != nil {
		t.Fatal(err)
	}
	lines := strings.Split(strings.TrimSpace(out.String()), "\n")
	for i, want := range [][]string{
		{"ID", "MACHINE", "PARENT", "STATUS"},
		{"9c0d11aa2b3c", "xps", "4f2e8a1b3c9d", "idle"},
		{"4f2e8a1b3c9d", "mac", "-", "idle"},
	} {
		if got := strings.Fields(lines[i])[:4]; strings.Join(got, " ") != strings.Join(want, " ") {
			t.Fatalf("line %d: %q, want prefix %q", i, lines[i], want)
		}
	}
}

func TestFindLastSkipsChildren(t *testing.T) {
	infos := []session.Info{
		{ID: childID, Cwd: "/w", Status: session.StatusIdle, Parent: &event.Parent{
			Session: parentID, Call: "call-1",
		}},
		{ID: parentID, Cwd: "/w", Status: session.StatusIdle},
	}
	var a app
	got, err := a.findLast(target{name: "xps"}, &options{cwd: "/w"}, infos)
	if err != nil || got.ID != parentID {
		t.Fatalf("got %q, %v; want %q", got.ID, err, parentID)
	}
	if _, err := a.findLast(target{name: "xps"}, &options{cwd: "/w"}, infos[:1]); err == nil {
		t.Fatal("found a child; want no session")
	}
}

func TestHeader(t *testing.T) {
	info := event.Session{
		Cwd:      "/w",
		Settings: event.Settings{Model: "m", Effort: "high", Permissions: "ask"},
	}
	for _, test := range []struct {
		parent *event.Parent
		want   string
	}{
		{nil, "ev session 9c0d11aa2b3c on xps | /w | m high | ask"},
		{
			&event.Parent{Session: parentID, Machine: "ciros-macbook-air", Call: "c"},
			"ev session 9c0d11aa2b3c on xps | subagent of 4f2e8a1b3c9d on ciros-macbook-air | /w | m high | ask",
		},
		{
			&event.Parent{Session: parentID, Call: "c"},
			"ev session 9c0d11aa2b3c on xps | subagent of 4f2e8a1b3c9d | /w | m high | ask",
		},
	} {
		info.Parent = test.parent
		if got := header(childID, "xps", info); got != test.want {
			t.Fatalf("got %q, want %q", got, test.want)
		}
	}
}

func TestCloseRefusesConflictingWorkspaceChoices(t *testing.T) {
	var stderr bytes.Buffer
	a := app{io: IO{Err: &stderr}}
	err := a.close(
		context.Background(),
		[]string{"--keep-workspace", "--discard-workspace", parentID},
	)
	if err == nil || !strings.Contains(err.Error(), "mutually exclusive") {
		t.Fatalf("conflicting archive choices: %v", err)
	}
}
