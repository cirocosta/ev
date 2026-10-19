package voice

import "time"

// Statuses of a server's voice attachment.
const (
	StatusOff        = "off"
	StatusConnecting = "connecting"
	StatusLive       = "live"
	StatusMuted      = "muted"
	StatusError      = "error"
)

// Audio sources of a server's voice.
const (
	SourceMicrophone = "microphone"
	SourceFile       = "file"
)

// State is a server's voice attachment as clients see it: the session it
// talks to, on which machine, and since when. Error says why voice
// stopped, when it did. Source says whether voice hears the microphone
// or a test file, so that scripts can refuse to start the microphone.
type State struct {
	Status  string    `json:"status"`
	Machine string    `json:"machine"`
	Session string    `json:"session"`
	Since   time.Time `json:"since,omitzero"`
	Voice   string    `json:"voice"`
	Source  string    `json:"source"`
	Error   string    `json:"error"`
}

// Control actions.
const (
	ActionStart  = "start"
	ActionStop   = "stop"
	ActionMute   = "mute"
	ActionUnmute = "unmute"
)

// Control is the body of POST /v1/voice: start voice on a session of a
// machine (empty for this one), or stop, mute, or unmute it.
type Control struct {
	Action  string `json:"action"`
	Machine string `json:"machine,omitzero"`
	Session string `json:"session,omitzero"`
}

// Frame types of the voice event stream.
const (
	FrameState      = "state"
	FrameLevel      = "level"
	FrameTranscript = "transcript"
	FrameRequest    = "request"
	FramePing       = "ping"
)

// Request statuses: sent to the session, accepted into its log, running
// in a turn, and done or failed when the turn ended.
const (
	RequestSent     = "sent"
	RequestAccepted = "accepted"
	RequestRunning  = "running"
	RequestDone     = "done"
	RequestFailed   = "failed"
)

// StateFrame carries the attachment's state; every stream starts with it.
type StateFrame struct {
	Type  string `json:"type"`
	State State  `json:"state"`
}

// LevelFrame carries the loudness of the microphone and of playback.
type LevelFrame struct {
	Type string  `json:"type"`
	Mic  float64 `json:"mic"`
	Out  float64 `json:"out"`
}

// TranscriptFrame carries one line of the conversation; partial lines
// share an id and replace each other, and the final one ends it.
type TranscriptFrame struct {
	Type  string `json:"type"`
	ID    string `json:"id"`
	Role  string `json:"role"`
	Text  string `json:"text"`
	Final bool   `json:"final"`
}

// RequestFrame carries the status of one delegation: ID is the voice
// model's delegation id and Input the session input it became.
type RequestFrame struct {
	Type     string `json:"type"`
	ID       string `json:"id"`
	Input    string `json:"input"`
	Text     string `json:"text"`
	Status   string `json:"status"`
	Revision uint64 `json:"revision"`
}

// PingFrame keeps a quiet stream alive.
type PingFrame struct {
	Type string `json:"type"`
}

// Frame reads any frame of the stream; Type says which fields are set.
type Frame struct {
	Type     string  `json:"type"`
	State    *State  `json:"state,omitzero"`
	Mic      float64 `json:"mic,omitzero"`
	Out      float64 `json:"out,omitzero"`
	ID       string  `json:"id,omitzero"`
	Role     string  `json:"role,omitzero"`
	Text     string  `json:"text,omitzero"`
	Final    bool    `json:"final,omitzero"`
	Input    string  `json:"input,omitzero"`
	Status   string  `json:"status,omitzero"`
	Revision uint64  `json:"revision,omitzero"`
}
