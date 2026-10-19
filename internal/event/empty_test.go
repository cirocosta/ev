package event

import "testing"

func TestEmptyWorkspaceLifecycle(t *testing.T) {
	e := managedStart()
	w := e.Session.Workspace
	*w = WorkspaceIntent{
		Materialization: "empty-v1",
		ID:              w.ID,
		Path:            w.Path,
		RequestHash:     w.RequestHash,
	}
	var s State
	e.Seq = 1
	if err := s.Apply(e); err != nil {
		t.Fatal(err)
	}
	b := selected()
	b.Seq = 2
	if err := s.Apply(b); err == nil {
		t.Fatal("empty workspace accepted Git base")
	}
	r := Event{
		Seq:            2,
		Type:           TypeWorkspaceReady,
		WorkspaceReady: &WorkspaceReady{ID: w.ID, Path: w.Path},
	}
	if err := s.Apply(r); err != nil {
		t.Fatal(err)
	}
	if !s.Runnable() || s.Workspace.Commit != "" {
		t.Fatalf("bad state: %+v", s.Workspace)
	}
}

func TestEmptyDiscoveryRequiresExplicitContext(t *testing.T) {
	d := DiscoveryContext{Owner: managedStart().Session.ID, Root: "/managed/workspace"}
	if err := d.check(d.Root); err == nil {
		t.Fatal("empty repository accepted without empty context")
	}
	d.Materialization = "empty-v1"
	if err := d.check(d.Root); err != nil {
		t.Fatal(err)
	}
	d.Repository = "example.com/repository"
	if err := d.check(d.Root); err == nil {
		t.Fatal("empty context accepted Git repository")
	}
}
