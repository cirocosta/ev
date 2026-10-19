package memory

import (
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
)

const project = "github.com/c/ev"

func openStore(t *testing.T, dir string) *Store {
	t.Helper()
	s, err := Open(dir, "mac")
	if err != nil {
		t.Fatal(err)
	}
	return s
}

func add(t *testing.T, s *Store, level, scope, text string) event.Fact {
	t.Helper()
	v, err := s.Add(
		Draft{Level: level, Scope: scope, Text: text},
		event.FactSource{Client: "t"},
		false,
	)
	if err != nil {
		t.Fatal(err)
	}
	return v.Fact
}

func ptr[T any](v T) *T { return &v }

// TestStoreKeepsEveryVersionAcrossARestart edits, forgets, and restores
// a fact, then reloads the files, torn last line and all.
func TestStoreKeepsEveryVersionAcrossARestart(t *testing.T) {
	dir := t.TempDir()
	s := openStore(t, dir)
	f := add(t, s, event.LevelProject, project, "Run make fmt check test before committing.")
	add(t, s, event.LevelMachine, "", "Rust lives in ~/.cargo/bin; prefix PATH with it.")
	by := event.FactSource{Client: "t"}
	if _, err := s.Change(
		f.ID,
		Edit{Text: ptr("Run make fmt check test; lint needs v2.")},
		by,
	); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Change(f.ID, Edit{Forgotten: ptr(true), Reason: "obsolete"}, by); err != nil {
		t.Fatal(err)
	}
	if got := s.Facts(event.LevelProject, project, false); len(got) != 0 {
		t.Fatalf("a forgotten fact is listed: %+v", got)
	}
	history := s.History(f.ID)
	if _, err := s.Revert(f.ID, history[1].Updated, by); err != nil {
		t.Fatal(err)
	}
	file, err := os.OpenFile(filepath.Join(dir, "machine.jsonl"), os.O_APPEND|os.O_WRONLY, 0)
	if err != nil {
		t.Fatal(err)
	}
	_, _ = file.WriteString(`{"id":"m00000`)
	_ = file.Close()

	s = openStore(t, dir)
	got, ok := s.Get(f.ID)
	if !ok || got.Forgotten || got.Text != "Run make fmt check test; lint needs v2." {
		t.Fatalf("after a restart the fact is %+v", got)
	}
	changes := []string{}
	for _, v := range s.History(f.ID) {
		changes = append(changes, v.Change)
	}
	want := []string{"add", "update", "forget", "revert"}
	if len(changes) != len(want) || changes[2] != "forget" || changes[3] != "revert" {
		t.Fatalf("history = %v, want %v", changes, want)
	}
	// the write after a torn line starts a line of its own.
	add(t, s, event.LevelMachine, "", "Homebrew lives in /opt/homebrew on this Mac.")
	s = openStore(t, dir)
	if n := len(s.Facts(event.LevelMachine, "", false)); n != 2 {
		t.Fatalf("%d machine facts, want 2", n)
	}
}

func TestStoreRefusesNearDuplicatesAndSecrets(t *testing.T) {
	s := openStore(t, t.TempDir())
	f := add(t, s, event.LevelProject, project, "Run make fmt check test before committing.")
	_, err := s.Add(Draft{
		Level: event.LevelProject, Scope: project,
		Text: "Before committing, run make fmt check test.",
	}, event.FactSource{}, false)
	var similar *Similar
	if !errors.As(err, &similar) || similar.Fact.ID != f.ID {
		t.Fatalf("a near duplicate: %v", err)
	}
	// another project may hold the same fact.
	add(
		t,
		s,
		event.LevelProject,
		"github.com/c/other",
		"Run make fmt check test before committing.",
	)
	_, err = s.Add(Draft{
		Level: event.LevelMachine,
		Text:  "deploy with token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
	}, event.FactSource{}, false)
	if err == nil {
		t.Fatal("a secret was stored")
	}
}

// TestMovesKeepOneLiveVersion moves a project fact to the machine: the
// project keeps a tombstone, and the fact lives at its new level.
func TestMovesKeepOneLiveVersion(t *testing.T) {
	dir := t.TempDir()
	s := openStore(t, dir)
	f := add(t, s, event.LevelProject, project, "Go is in /usr/local/go/bin on this host.")
	versions, err := s.Change(f.ID, Edit{Level: event.LevelMachine}, event.FactSource{})
	if err != nil {
		t.Fatal(err)
	}
	if len(versions) != 2 || !versions[0].Forgotten || versions[1].Level != event.LevelMachine {
		t.Fatalf("a move wrote %+v", versions)
	}
	s = openStore(t, dir)
	if got := s.Facts(event.LevelProject, project, false); len(got) != 0 {
		t.Fatalf("the project still lists %+v", got)
	}
	if got := s.Facts(event.LevelMachine, "", false); len(got) != 1 || got[0].ID != f.ID {
		t.Fatalf("the machine lists %+v", got)
	}
}

// TestNewerVersionsWinWhateverTheClock writes on a machine whose clock is
// behind the version it changes: the change still supersedes it, and a
// version from elsewhere wins only when it is newer.
func TestNewerVersionsWinWhateverTheClock(t *testing.T) {
	s := openStore(t, t.TempDir())
	future := time.Now().Add(time.Hour)
	theirs := event.Version{
		Fact: event.Fact{
			ID: "m0123456789", Level: event.LevelProject, Scope: project,
			Text: "Written on a machine with a fast clock.", Updated: future,
		},
		Change: event.ChangeAdd, By: event.FactSource{Machine: "xps"},
	}
	if _, err := s.Put(theirs); err != nil {
		t.Fatal(err)
	}
	if _, err := s.Change(
		theirs.ID,
		Edit{Text: ptr("Changed here, behind.")},
		event.FactSource{},
	); err != nil {
		t.Fatal(err)
	}
	stale := theirs
	stale.Text, stale.Updated = "An older version arriving late.", future.Add(-time.Minute)
	if _, err := s.Put(stale); err != nil {
		t.Fatal(err)
	}
	if got, _ := s.Get(theirs.ID); got.Text != "Changed here, behind." {
		t.Fatalf("the fact is %q", got.Text)
	}
}

func TestWatchReplaysThenFollows(t *testing.T) {
	s := openStore(t, t.TempDir())
	add(t, s, event.LevelMachine, "", "The first fact about this machine.")
	w := s.Watch(0)
	defer w.Close()
	if len(w.Replay) != 1 || w.Replay[0].Seq != 1 {
		t.Fatalf("replay = %+v", w.Replay)
	}
	f := add(t, s, event.LevelMachine, "", "A second, unrelated note on disks.")
	select {
	case v := <-w.C:
		if v.ID != f.ID || v.Seq != 2 {
			t.Fatalf("watched %+v", v)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("no version arrived")
	}
}
