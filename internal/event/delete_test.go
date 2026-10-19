package event

import "testing"

func TestDeleteIntentFold(t *testing.T) {
	var s State
	if err := s.Apply(
		Event{Seq: 1, Type: TypeSession, Session: &Session{ID: NewID(), Cwd: "/tmp"}},
	); err != nil {
		t.Fatal(err)
	}
	intent := Event{Seq: 2, Type: TypeDelete, Delete: &DeleteIntent{Workspace: true}}
	if err := s.Apply(intent); err == nil {
		t.Fatal("deleted live session")
	}
	if err := s.Apply(Event{Seq: 2, Type: TypeClose}); err != nil {
		t.Fatal(err)
	}
	intent.Seq = 3
	if err := s.Apply(intent); err != nil {
		t.Fatal(err)
	}
	intent.Delete.Workspace = false
	if !s.Delete.Workspace {
		t.Fatal("intent aliases caller")
	}
	if err := s.Apply(Event{Seq: 4, Type: TypeMeta, Meta: &MetaChange{}}); err == nil {
		t.Fatal("accepted event after deletion intent")
	}
	if s.LastSeq != 3 {
		t.Fatal("failed event advanced fold")
	}
}
