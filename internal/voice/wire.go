package voice

import "github.com/cirocosta/ev/sdk/go/api"

type (
	// State is a server's voice attachment as clients see it: the session it
	// talks to, on which machine, and since when. Error says why voice
	// stopped, when it did. Source says whether voice hears the microphone
	// or a test file, so that scripts can refuse to start the microphone.
	State = api.VoiceState
	// Control is the body of POST /v1/voice: start voice on a session of a
	// machine (empty for this one), or stop, mute, or unmute it.
	Control = api.VoiceControl
	// StateFrame carries the attachment's state; every stream starts with it.
	StateFrame = api.VoiceStateFrame
	// LevelFrame carries the loudness of the microphone and of playback.
	LevelFrame = api.VoiceLevelFrame
	// TranscriptFrame carries one line of the conversation; partial lines
	// share an id and replace each other, and the final one ends it.
	TranscriptFrame = api.VoiceTranscriptFrame
	// RequestFrame carries the status of one delegation: ID is the voice
	// model's delegation id and Input the session input it became.
	RequestFrame = api.VoiceRequestFrame
	// PingFrame keeps a quiet stream alive.
	PingFrame = api.VoicePingFrame
	// Frame reads any frame of the stream; Type says which fields are set.
	Frame = api.VoiceFrame
)

// Voice attachment states, controls and stream frame kinds.
const (
	StatusOff        = api.VoiceStatusOff
	StatusConnecting = api.VoiceStatusConnecting
	StatusLive       = api.VoiceStatusLive
	StatusMuted      = api.VoiceStatusMuted
	StatusError      = api.VoiceStatusError
	SourceMicrophone = api.VoiceSourceMicrophone
	SourceFile       = api.VoiceSourceFile
	ActionStart      = api.VoiceActionStart
	ActionStop       = api.VoiceActionStop
	ActionMute       = api.VoiceActionMute
	ActionUnmute     = api.VoiceActionUnmute
	FrameState       = api.VoiceFrameState
	FrameLevel       = api.VoiceFrameLevel
	FrameTranscript  = api.VoiceFrameTranscript
	FrameRequest     = api.VoiceFrameRequest
	FramePing        = api.VoiceFramePing
	RequestSent      = api.VoiceRequestSent
	RequestAccepted  = api.VoiceRequestAccepted
	RequestRunning   = api.VoiceRequestRunning
	RequestDone      = api.VoiceRequestDone
	RequestFailed    = api.VoiceRequestFailed
)
