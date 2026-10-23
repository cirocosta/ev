package event

import "errors"

// DeleteIntent records irreversible cleanup before removing any resources.
type DeleteIntent struct {
	Workspace bool `json:"workspace"`
}

func (s *State) applyDelete(e Event) error {
	if e.Delete == nil || !s.Closed || s.Turn != "" || len(s.queue) != 0 {
		return errors.New("only closed idle sessions can be deleted")
	}
	intent := *e.Delete
	s.Delete = &intent
	return nil
}
