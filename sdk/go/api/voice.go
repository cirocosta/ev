package api

import "time"

// Statuses of a server's voice attachment.
const (
	VoiceStatusOff        = "off"
	VoiceStatusConnecting = "connecting"
	VoiceStatusLive       = "live"
	VoiceStatusMuted      = "muted"
	VoiceStatusError      = "error"
)

// Audio sources of a server's voice.
const (
	VoiceSourceMicrophone = "microphone"
	VoiceSourceFile       = "file"
)

// VoiceState is a server's voice attachment as clients see it: the session it
// talks to, on which machine, and since when. Error says why voice
// stopped, when it did. Source says whether voice hears the microphone
// or a test file, so that scripts can refuse to start the microphone.
type VoiceState struct {
	Status  string    `json:"status"`
	Machine string    `json:"machine"`
	Session string    `json:"session"`
	Since   time.Time `json:"since,omitzero"`
	Voice   string    `json:"voice"`
	Source  string    `json:"source"`
	Error   string    `json:"error"`
}

// VoiceControl actions.
const (
	VoiceActionStart  = "start"
	VoiceActionStop   = "stop"
	VoiceActionMute   = "mute"
	VoiceActionUnmute = "unmute"
)

// VoiceControl is the body of POST /v1/voice: start voice on a session of a
// machine (empty for this one), or stop, mute, or unmute it.
type VoiceControl struct {
	Action  string `json:"action"`
	Machine string `json:"machine,omitzero"`
	Session string `json:"session,omitzero"`
}

// VoiceFrame types of the voice event stream.
const (
	VoiceFrameState      = "state"
	VoiceFrameLevel      = "level"
	VoiceFrameTranscript = "transcript"
	VoiceFrameRequest    = "request"
	VoiceFramePing       = "ping"
)

// Request statuses: sent to the session, accepted into its log, running
// in a turn, and done or failed when the turn ended.
const (
	VoiceRequestSent     = "sent"
	VoiceRequestAccepted = "accepted"
	VoiceRequestRunning  = "running"
	VoiceRequestDone     = "done"
	VoiceRequestFailed   = "failed"
)

// VoiceStateFrame carries the attachment's state; every stream starts with it.
type VoiceStateFrame struct {
	Type  string     `json:"type"`
	State VoiceState `json:"state"`
}

// VoiceLevelFrame carries the loudness of the microphone and of playback.
type VoiceLevelFrame struct {
	Type string  `json:"type"`
	Mic  float64 `json:"mic"`
	Out  float64 `json:"out"`
}

// VoiceTranscriptFrame carries one line of the conversation; partial lines
// share an id and replace each other, and the final one ends it.
type VoiceTranscriptFrame struct {
	Type  string `json:"type"`
	ID    string `json:"id"`
	Role  string `json:"role"`
	Text  string `json:"text"`
	Final bool   `json:"final"`
}

// VoiceRequestFrame carries the status of one delegation: ID is the voice
// model's delegation id and Input the session input it became.
type VoiceRequestFrame struct {
	Type     string `json:"type"`
	ID       string `json:"id"`
	Input    string `json:"input"`
	Text     string `json:"text"`
	Status   string `json:"status"`
	Revision uint64 `json:"revision"`
}

// VoicePingFrame keeps a quiet stream alive.
type VoicePingFrame struct {
	Type string `json:"type"`
}

// VoiceFrame reads any frame of the stream; Type says which fields are set.
type VoiceFrame struct {
	Type     string      `json:"type"`
	State    *VoiceState `json:"state,omitzero"`
	Mic      float64     `json:"mic,omitzero"`
	Out      float64     `json:"out,omitzero"`
	ID       string      `json:"id,omitzero"`
	Role     string      `json:"role,omitzero"`
	Text     string      `json:"text,omitzero"`
	Final    bool        `json:"final,omitzero"`
	Input    string      `json:"input,omitzero"`
	Status   string      `json:"status,omitzero"`
	Revision uint64      `json:"revision,omitzero"`
}
