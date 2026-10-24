package event

import "testing"

func TestArchiveFold(t *testing.T) {
	var s State
	if err := s.Apply(
		Event{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID(), Cwd: "/tmp"}},
	); err != nil {
		t.Fatal(err)
	}
	a := Event{Seq: 2, Type: TypeArchive, Archive: &Archive{}}
	if err := s.Apply(a); err == nil {
		t.Fatal("accepted live cleanup")
	}
	if err := s.Apply(Event{Seq: 2, Type: TypeClose}); err != nil {
		t.Fatal(err)
	}
	a.Seq = 3
	if err := s.Apply(a); err != nil {
		t.Fatal(err)
	}
	a.Archive.Complete = true
	if s.Archive.Complete {
		t.Fatal("fold aliases event")
	}
	a.Seq = 4
	a.Archive.KeepWorkspace = true
	if err := s.Apply(a); err != nil {
		t.Fatal(err)
	}
	if !s.Archive.Complete || !s.Archive.KeepWorkspace {
		t.Fatal("keep decision lost")
	}
	a.Seq = 5
	if err := s.Apply(a); err == nil {
		t.Fatal("changed completed decision")
	}
}
