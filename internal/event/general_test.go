package event

import "testing"

func TestGeneralRejectsConflictingSessionLinks(t *testing.T) {
	for _, test := range []struct {
		name    string
		session Session
	}{
		{"parent", Session{ID: NewID(), General: true, Parent: &Parent{Session: NewID(), Call: "call"}}},
		{"workspace", Session{ID: NewID(), General: true, Workspace: &WorkspaceIntent{}}},
		{"discovery", Session{ID: NewID(), General: true, Discovery: &DiscoveryContext{}}},
	} {
		t.Run(test.name, func(t *testing.T) {
			var state State
			if err := state.Apply(
				Event{Seq: 1, Type: TypeSession, Session: &test.session},
			); err == nil {
				t.Fatal("conflicting General links accepted")
			}
			if state.Session.ID != "" {
				t.Fatal("failed session mutated state")
			}
		})
	}
}
