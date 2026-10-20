package event

import "fmt"

// Delegation records immutable launch intent or a child observation.
type Delegation struct {
	LaunchPending bool   `json:"launch_pending,omitzero"`
	Action        string `json:"action"`
	Child         string `json:"child,omitzero"`
	Call          string `json:"call,omitzero"`
	Machine       string `json:"machine,omitzero"`
	Task          string `json:"task,omitzero"`
	Cwd           string `json:"cwd,omitzero"`
	Permissions   string `json:"permissions,omitzero"`
	Status        string `json:"status,omitzero"`
	Text          string `json:"text,omitzero"`
}

// DelegationState is the durable state of one task, not later child turns.
type DelegationState struct {
	Child, Call, Machine, Task, Cwd, Permissions, Status, Text string
	Paused, Delivered, Launched                                bool
}

// Terminal reports whether observation of this task has finished.
func (d DelegationState) Terminal() bool {
	return d.Status == Done || d.Status == Failed || d.Status == Interrupted
}

// Delegation finds an owned child, returning nil when absent.
func (s *State) Delegation(child string) *DelegationState {
	for i := range s.Delegations {
		if s.Delegations[i].Child == child {
			return &s.Delegations[i]
		}
	}
	return nil
}

// DelegationActive counts unfinished tasks, including unreachable children.
func (s *State) DelegationActive() int {
	n := 0
	for _, d := range s.Delegations {
		if !d.Terminal() {
			n++
		}
	}
	return n
}

// DelegationPending reports eligible results awaiting delivery.
func (s *State) DelegationPending() bool {
	for _, d := range s.Delegations {
		if d.Terminal() && !d.Delivered && !d.Paused {
			return true
		}
	}
	return false
}

// DelegationWorking includes eligible unfinished work and pending results.
func (s *State) DelegationWorking() bool {
	for _, d := range s.Delegations {
		if !d.Paused && (!d.Terminal() || !d.Delivered) {
			return true
		}
	}
	return false
}

func (s *State) applyDelegation(e Event) error {
	d := e.Delegation
	if d == nil {
		return fmt.Errorf("missing delegation")
	}
	switch d.Action {
	case "pause":
		for i := range s.Delegations {
			s.Delegations[i].Paused = true
		}
		return nil
	case "start":
		return s.startDelegation(*d)
	case "launch":
		old := s.Delegation(d.Child)
		if old == nil || old.Terminal() {
			return fmt.Errorf("launch of absent or terminal delegation")
		}
		old.Launched = true
		return nil
	case "update":
		return s.updateDelegation(*d)
	}
	return fmt.Errorf("unknown delegation action %q", d.Action)
}

func (s *State) startDelegation(d Delegation) error {
	if d.Child != ChildID(s.Session.ID, d.Call) || d.Call == "" || d.Task == "" ||
		!ValidPermissions(d.Permissions) ||
		s.Delegation(d.Child) != nil {
		return fmt.Errorf("invalid delegation intent")
	}
	if d.Status != "starting" {
		return fmt.Errorf("delegation must start as starting")
	}
	s.Delegations = append(
		s.Delegations,
		DelegationState{
			Child:       d.Child,
			Call:        d.Call,
			Machine:     d.Machine,
			Task:        d.Task,
			Cwd:         d.Cwd,
			Permissions: d.Permissions,
			Status:      d.Status,
			// legacy intents may have run without a launch marker.
			Launched: !d.LaunchPending,
		},
	)
	return nil
}

func (s *State) updateDelegation(d Delegation) error {
	old := s.Delegation(d.Child)
	if old == nil || old.Terminal() {
		return fmt.Errorf("update of absent or terminal delegation")
	}
	switch d.Status {
	case "starting", "running", "unreachable", Done, Failed, Interrupted:
	default:
		return fmt.Errorf("invalid delegation status")
	}
	old.Status, old.Text = d.Status, d.Text
	if d.Machine != "" {
		old.Machine = d.Machine
	}
	return nil
}
