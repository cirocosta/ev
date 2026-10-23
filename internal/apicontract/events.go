package apicontract

import (
	"reflect"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/voice"
)

// eventVariants adds the envelope discriminator without copying event payload types.
func eventVariants(value schema) {
	choices := []schema{}
	for _, variant := range eventPayloads {
		choice := schema{"properties": schema{"type": schema{"const": variant.kind}}}
		if variant.payload != "" {
			choice["required"] = []string{variant.payload}
		}
		choices = append(choices, choice)
	}
	value["oneOf"] = choices
	value["description"] = "One persisted log event or live frame; type selects its payload. Persisted sequence numbers are consecutive; live frames omit seq."
}

type eventPayload struct{ kind, payload string }

var eventPayloads = []eventPayload{
	{event.TypeSession, "session"},
	{event.TypeInput, "input"},
	{event.TypeDiscard, "discard"},
	{event.TypeTurnStart, "turn_start"},
	{event.TypeMessage, "message"},
	{event.TypeApproval, "approval"},
	{event.TypeDecision, "decision"},
	{event.TypeQuestion, "question"},
	{event.TypeAnswer, "answer"},
	{event.TypeTurnEnd, "turn_end"},
	{event.TypeCompact, "compact"},
	{event.TypeCompactAttempt, "compact_attempt"},
	{event.TypeClose, ""},
	{event.TypeSettings, "settings"},
	{event.TypeMeta, "meta"},
	{event.TypeMemory, "memory"},
	{event.TypeDelegation, "delegation"},
	{event.TypeChildActivity, "child_activity"},
	{event.TypeStatus, "status"},
	{event.TypeText, "text"},
	{event.TypeLive, "live"},
	{event.TypeControl, "control"},
	{event.TypePing, ""},
	{event.TypeFileEdit, "file_edit"},
	{event.TypeVoice, "voice"},
	{event.TypePlanning, "planning"},
	{event.TypeGoal, "goal"},
	{event.TypeWorkspaceBase, "workspace_base"},
	{event.TypeWorkspaceReady, "workspace_ready"},
	{event.TypeWorkspaceError, "workspace_error"},
	{event.TypeAsideClose, ""},
	{event.TypeArchive, "archive"},
	{event.TypeArchiveReview, "review"},
	{event.TypeDelete, "delete"},
	{event.TypeObservation, "observation"},
	{event.TypeCompanionExchange, "companion_exchange"},
	{event.TypeCompanionBoundary, "companion_boundary"},
	{event.TypeDiagramRepair, "diagram_repair"},
}

func voiceDiscriminator(t reflect.Type) schema {
	return schema{"properties": schema{"type": schema{"const": voiceTypes[t]}}}
}

var voiceTypes = map[reflect.Type]string{
	reflect.TypeFor[voice.StateFrame]():      voice.FrameState,
	reflect.TypeFor[voice.LevelFrame]():      voice.FrameLevel,
	reflect.TypeFor[voice.TranscriptFrame](): voice.FrameTranscript,
	reflect.TypeFor[voice.RequestFrame]():    voice.FrameRequest,
	reflect.TypeFor[voice.PingFrame]():       voice.FramePing,
}
