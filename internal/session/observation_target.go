package session

import (
	"encoding/json"
	"fmt"

	"github.com/cirocosta/ev/internal/event"
)

// ObservationMarker inspects derived listing metadata without loading a runtime.
// Accepted progress is part of the marker so bounded backlog keeps draining.
func (m *Manager) ObservationMarker(id string) (string, error) {
	info, err := m.Describe(id)
	if err != nil {
		return "", err
	}
	return observationInfoMarker(info), nil
}

func observationInfoMarker(info Info) string {
	if info.Aside != nil || info.Parent != nil || info.General || info.Archive != nil ||
		info.Status == StatusClosed {
		return ""
	}
	if info.Workspace != nil && (info.Provisioning == nil || !info.Provisioning.Ready) {
		return ""
	}
	var through uint64
	if info.Label != nil {
		through = info.Label.Through
	}
	if info.SourceSeq <= through {
		return ""
	}
	return fmt.Sprintf("%s:%d:%d", event.CompanionID(info.ID), through, info.SourceSeq)
}

func latestObservationSource(events []event.Event) uint64 {
	for i := len(events) - 1; i >= 0; i-- {
		if event.ObservationSource(events[i]) {
			return events[i].Seq
		}
	}
	return 0
}

func (tail *logTail) readSourceSequence(kind string, line []byte) {
	if !event.ObservationSource(event.Event{Type: kind}) {
		return
	}
	var source struct {
		Seq uint64 `json:"seq"`
	}
	if json.Unmarshal(line, &source) == nil {
		tail.sourceSeq = source.Seq
	}
}
