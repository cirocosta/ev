package event

import "errors"

// TypeArchive records the archive cleanup lifecycle.
const TypeArchive = "archive"

// Archive records a cleanup intent or a completed keep/remove decision.
// Force is deliberately not persisted: each destructive retry needs consent.
type Archive struct {
	KeepWorkspace bool `json:"keep_workspace"`
	Complete      bool `json:"complete"`
}

func (s *State) applyArchive(e Event) error {
	if s.Review != nil && e.Archive != nil && e.Archive.KeepWorkspace {
		return errors.New("reviewed archives cannot keep the workspace")
	}
	if !s.Closed || e.Archive == nil {
		return errors.New("archive cleanup requires a closed session")
	}
	if s.Archive != nil && s.Archive.Complete {
		return errors.New("archive cleanup already completed")
	}
	a := *e.Archive
	s.Archive = &a
	return nil
}
