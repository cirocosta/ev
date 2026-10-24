package event

import "errors"

// TypePlanning records an explicit change of the session's planning mode.
const TypePlanning = "planning"

// PlanningChange is a controller's explicit mode selection.
type PlanningChange struct {
	Enabled bool   `json:"enabled"`
	Client  string `json:"client"`
}

// PlanningState retains the ordinary draft path even after leaving the mode.
type PlanningState struct {
	Enabled bool   `json:"enabled"`
	Path    string `json:"path"`
}

func (s *State) applyPlanning(e Event) error {
	if e.Planning == nil {
		return errors.New("missing planning change")
	}
	s.Planning = &PlanningState{
		Enabled: e.Planning.Enabled,
		Path:    ".ev.local/plans/" + s.Session.ID + ".md",
	}
	return nil
}
