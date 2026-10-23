package event

import "errors"

// TypeAsideClose records irreversible close-after-turn intent.
const TypeAsideClose = "aside.close"

// Aside captures immutable execution policy and creation identity.
type Aside struct {
	PolicyVersion int    `json:"policy_version"`
	Policy        string `json:"policy"`
	RequestHash   string `json:"request_hash"`
	DisplayCwd    string `json:"display_cwd"`
}

func (s *State) applyAsideClose(Event) error {
	if s.Session.Aside == nil || s.Closed {
		return errors.New("close intent requires an open aside")
	}
	s.AsideClosing = true
	return nil
}
