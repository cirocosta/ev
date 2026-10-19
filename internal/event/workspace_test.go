package event

import (
	"encoding/json"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/skill"
)

func managedStart() Event {
	e := start()
	e.Session.ID = strings.Repeat("a", 32)
	e.Session.Cwd = "/state/workspaces/" + e.Session.ID
	e.Session.Workspace = &WorkspaceIntent{
		Alias:        "ev",
		Endpoint:     "https://example.com/ev",
		EndpointHash: strings.Repeat("b", 64),
		Repository:   "example.com/ev",
		RequestHash:  strings.Repeat("c", 64),
		BaseRef:      "refs/heads/main",
		ID:           e.Session.ID,
		Path:         e.Session.Cwd,
		Branch:       "ev/task/" + e.Session.ID,
	}
	return e
}

func selected() Event {
	return Event{
		Type:          TypeWorkspaceBase,
		WorkspaceBase: &WorkspaceBase{Commit: strings.Repeat("d", 40)},
	}
}

func ready() Event {
	intent := managedStart().Session.Workspace
	return Event{Type: TypeWorkspaceReady, WorkspaceReady: &WorkspaceReady{
		ID:           intent.ID,
		Path:         intent.Path,
		Branch:       intent.Branch,
		Commit:       selected().WorkspaceBase.Commit,
		Instructions: "recorded instructions",
		Skills:       []skill.Skill{{Name: "local", Path: intent.Path + "/skills/local/SKILL.md"}},
	}}
}

func TestWorkspaceLifecycleReplay(t *testing.T) {
	events := []Event{
		managedStart(),
		{
			Type:           TypeWorkspaceError,
			WorkspaceError: &WorkspaceError{Phase: "fetch", Message: "fetch failed; check access"},
		},
		selected(),
		ready(),
		input("i", Queue, "task"),
	}
	var state State
	for i, e := range events {
		e.Seq = uint64(i + 1)
		data, err := json.Marshal(e)
		if err != nil {
			t.Fatal(err)
		}
		var replay Event
		if err := json.Unmarshal(data, &replay); err != nil {
			t.Fatal(err)
		}
		if err := state.Apply(replay); err != nil {
			t.Fatal(err)
		}
	}
	if !state.Workspace.Ready || state.Workspace.Commit != selected().WorkspaceBase.Commit ||
		state.Workspace.Error != nil {
		t.Fatalf("workspace: %+v", state.Workspace)
	}
	if state.Session.Instructions != "recorded instructions" || len(state.Session.Skills) != 1 ||
		!state.Seen("i") {
		t.Fatalf("session: %+v", state.Session)
	}
	if !fold(t, start()).Runnable() {
		t.Fatal("legacy session is not ready")
	}
}

func TestWorkspaceRejectsInvalidTransitionsAtomically(t *testing.T) {
	badReady := ready()
	copyReady := *badReady.WorkspaceReady
	copyReady.Path = "/other"
	badReady.WorkspaceReady = &copyReady
	for name, tc := range map[string]struct {
		prefix []Event
		next   Event
	}{
		"legacy base":        {[]Event{start()}, selected()},
		"legacy ready":       {[]Event{start()}, ready()},
		"legacy error":       {[]Event{start()}, Event{Type: TypeWorkspaceError, WorkspaceError: &WorkspaceError{Phase: "fetch", Message: "failed"}}},
		"input before ready": {[]Event{managedStart()}, input("i", Queue, "task")},
		"turn before ready":  {[]Event{managedStart()}, Event{Type: TypeTurnStart, TurnStart: &TurnStart{ID: "t"}}},
		"ready before base":  {[]Event{managedStart()}, ready()},
		"base twice":         {[]Event{managedStart(), selected()}, selected()},
		"wrong binding":      {[]Event{managedStart(), selected()}, badReady},
		"ready twice":        {[]Event{managedStart(), selected(), ready()}, ready()},
		"base after ready":   {[]Event{managedStart(), selected(), ready()}, selected()},
		"error after ready":  {[]Event{managedStart(), selected(), ready()}, Event{Type: TypeWorkspaceError, WorkspaceError: &WorkspaceError{Phase: "fetch", Message: "failed"}}},
		"missing base":       {[]Event{managedStart()}, Event{Type: TypeWorkspaceBase}},
		"missing ready":      {[]Event{managedStart(), selected()}, Event{Type: TypeWorkspaceReady}},
		"missing error":      {[]Event{managedStart()}, Event{Type: TypeWorkspaceError}},
	} {
		t.Run(name, func(t *testing.T) {
			state := fold(t, tc.prefix...)
			before, err := json.Marshal(state)
			if err != nil {
				t.Fatal(err)
			}
			next := tc.next
			next.Seq = state.LastSeq + 1
			if err := state.Apply(next); err == nil {
				t.Fatal("accepted invalid transition")
			}
			after, err := json.Marshal(state)
			if err != nil {
				t.Fatal(err)
			}
			if !reflect.DeepEqual(before, after) {
				t.Fatalf("invalid event mutated state: %s\n%s", before, after)
			}
		})
	}
}

func TestWorkspaceIntentRejectsInconsistentSession(t *testing.T) {
	for _, mutate := range []func(*Session){
		func(s *Session) { s.Cwd = "/other" },
		func(s *Session) { s.Workspace.Branch = "main" },
		func(s *Session) { s.Workspace.ID = NewID() },
		func(s *Session) { s.Instructions = "premature" },
		func(s *Session) { s.Parent = &Parent{Session: NewID(), Call: "c"} },
		func(s *Session) { s.Routine = &RoutineRun{ID: "r"} },
	} {
		e := managedStart()
		mutate(e.Session)
		e.Seq = 1
		var state State
		if err := state.Apply(e); err == nil {
			t.Fatalf("accepted inconsistent intent: %+v", e.Session)
		}
		if state.LastSeq != 0 || state.Session.ID != "" {
			t.Fatal("invalid intent changed state")
		}
	}
}

func TestWorkspaceFailureRetainsSelection(t *testing.T) {
	s := fold(t, managedStart(), selected(), Event{
		Type: TypeWorkspaceError,
		WorkspaceError: &WorkspaceError{
			Phase:   "worktree",
			Message: "inspect partial worktree before retrying",
		},
	})
	if s.Runnable() || s.Workspace.Commit != selected().WorkspaceBase.Commit ||
		s.Workspace.Error == nil {
		t.Fatalf("failure changed selection or readiness: %+v", s.Workspace)
	}
	e := ready()
	e.Seq = s.LastSeq + 1
	if err := s.Apply(e); err != nil {
		t.Fatal(err)
	}
	if !s.Runnable() || s.Workspace.Error != nil {
		t.Fatal("matching continuation did not become ready")
	}
}

func TestWorkspaceFoldOwnsPayloads(t *testing.T) {
	initial := managedStart()
	s := fold(t, initial, selected())
	initial.Session.Workspace.Path = "/changed"
	if s.Session.Workspace.Path != s.Session.Cwd {
		t.Fatal("intent aliases event payload")
	}
	e := ready()
	e.Seq = s.LastSeq + 1
	if err := s.Apply(e); err != nil {
		t.Fatal(err)
	}
	e.WorkspaceReady.Skills[0].Name = "changed"
	if s.Session.Skills[0].Name != "local" {
		t.Fatal("catalog aliases readiness payload")
	}
}

func TestMaterializationRecipeFoldIsAtomic(t *testing.T) {
	for _, recipe := range []string{"", "not-a-digest", strings.Repeat("A", 64)} {
		initial := managedStart()
		initial.Session.Workspace.Materialization = "git-copy-v1"
		state := fold(t, initial)
		before, err := json.Marshal(state)
		if err != nil {
			t.Fatal(err)
		}
		base := selected()
		base.WorkspaceBase.RecipeKey = recipe
		base.Seq = state.LastSeq + 1
		if err := state.Apply(base); err == nil {
			t.Fatalf("accepted recipe %q", recipe)
		}
		after, err := json.Marshal(state)
		if err != nil {
			t.Fatal(err)
		}
		if string(before) != string(after) {
			t.Fatal("invalid recipe changed state")
		}
	}
	initialFormat := managedStart()
	initialFormat.Session.Workspace.Materialization = "git-copy-v1"
	formatState := fold(t, initialFormat)
	badFormat := selected()
	badFormat.Seq = formatState.LastSeq + 1
	badFormat.WorkspaceBase.Commit = strings.Repeat("a", 64)
	badFormat.WorkspaceBase.RecipeKey = strings.Repeat("e", 64)
	if err := formatState.Apply(badFormat); err == nil || formatState.Workspace.Commit != "" {
		t.Fatal("unsupported object format changed selection")
	}
	initial := managedStart()
	initial.Session.Workspace.Materialization = "git-copy-v1"
	base := selected()
	base.WorkspaceBase.RecipeKey = strings.Repeat("e", 64)
	state := fold(t, initial, base, ready())
	if state.Workspace.RecipeKey != base.WorkspaceBase.RecipeKey {
		t.Fatal("recipe lost")
	}
	initial = managedStart()
	initial.Session.Workspace.Materialization = "unknown"
	initial.Seq = 1
	var empty State
	if err := empty.Apply(initial); err == nil || empty.Session.ID != "" {
		t.Fatal("unknown materialization accepted or mutated state")
	}
}
