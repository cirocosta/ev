package memory

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// TestTwoStoresConverge edits one project on two machines, one of them
// forgetting a fact the other changed later, and merges both ways: both
// end with the same facts, digests, and histories.
func TestTwoStoresConverge(t *testing.T) {
	mac, xps := openStore(t, t.TempDir()), openStore(t, t.TempDir())
	xps.Machine = "xps"
	f := add(t, mac, event.LevelProject, project, "Run make check before committing.")
	add(t, mac, event.LevelMachine, "", "This Mac has 16 GB of memory.")
	if n, err := xps.Merge(mac.ProjectVersions(project)); err != nil || n != 1 {
		t.Fatalf("merged %d, %v", n, err)
	}
	if _, err := xps.Change(f.ID, Edit{Forgotten: new(true)}, event.FactSource{}); err != nil {
		t.Fatal(err)
	}
	if _, err := mac.Change(f.ID, Edit{Text: new("Run make check test before committing.")},
		event.FactSource{}); err != nil {
		t.Fatal(err)
	}
	add(t, xps, event.LevelProject, project, "Benchmarks need a quiet machine.")
	for range 2 {
		if _, err := mac.Merge(xps.ProjectVersions(project)); err != nil {
			t.Fatal(err)
		}
		if _, err := xps.Merge(mac.ProjectVersions(project)); err != nil {
			t.Fatal(err)
		}
	}
	if mac.Digests()[project] != xps.Digests()[project] {
		t.Fatalf("digests differ: %+v %+v", mac.Digests(), xps.Digests())
	}
	a, b := mac.Facts(
		event.LevelProject,
		project,
		false,
	), xps.Facts(
		event.LevelProject,
		project,
		false,
	)
	if len(a) != len(b) || len(a) != 2 {
		t.Fatalf("facts differ: %+v vs %+v", a, b)
	}
	// the change came after the forget, so the fact lives on both.
	if got, _ := xps.Get(
		f.ID,
	); got.Forgotten ||
		got.Text != "Run make check test before committing." {
		t.Fatalf("xps holds %+v", got)
	}
	if len(xps.History(f.ID)) != 3 {
		t.Fatalf("history = %+v", xps.History(f.ID))
	}
	if len(xps.Facts(event.LevelMachine, "", false)) != 0 {
		t.Fatal("machine facts were synced")
	}
}

func TestMergeSkipsWhatAPeerShouldNotSend(t *testing.T) {
	s := openStore(t, t.TempDir())
	bad := []event.Version{
		{Fact: event.Fact{ID: "m0123456789", Level: event.LevelMachine, Text: "a machine fact"}},
		{Fact: event.Fact{
			ID: "m0123456780", Level: event.LevelProject, Scope: project,
			Text: "token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
		}},
		{Fact: event.Fact{ID: "nope", Level: event.LevelProject, Scope: project, Text: "x"}},
	}
	for i := range bad {
		bad[i].Updated = bad[i].Created.Add(1)
	}
	if n, err := s.Merge(bad); err != nil || n != 0 {
		t.Fatalf("merged %d, %v", n, err)
	}
}
