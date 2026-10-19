package server

import (
	"errors"
	"net/http"

	"github.com/cirocosta/ev/internal/voice"
)

// Voice owns the voice of a server: one spoken conversation attached to a
// session, with its audio on this machine.
type Voice interface {
	State() voice.State
	// Control starts, stops, mutes, or unmutes voice for client.
	Control(client string, c voice.Control) (voice.State, error)
	// Subscribe returns stream frames, the state first, and a function
	// that ends the subscription; the channel closes when the client falls
	// behind.
	Subscribe() (<-chan any, func())
	// Close stops voice for a server that stops.
	Close()
}

// voiceOwner returns the server's voice for a trusted client. Voice opens
// this machine's microphone, so only clients on the local socket may run
// it.
func (h *handler) voiceOwner(w http.ResponseWriter, r *http.Request) (Voice, string, bool) {
	client, ok := clientOf(w, r)
	if !ok {
		return nil, "", false
	}
	switch {
	case !h.trusted:
		fail(w, http.StatusForbidden, CodeForbidden,
			errors.New("voice runs only for clients on its machine's local socket"))
		return nil, "", false
	case h.config.Voice == nil:
		fail(w, http.StatusNotFound, CodeNotFound, errors.New("this server runs no voice"))
		return nil, "", false
	}
	return h.config.Voice, client, true
}

func (h *handler) voiceState(w http.ResponseWriter, r *http.Request) {
	if v, _, ok := h.voiceOwner(w, r); ok {
		reply(w, v.State())
	}
}

func (h *handler) voiceControl(w http.ResponseWriter, r *http.Request) {
	v, client, ok := h.voiceOwner(w, r)
	if !ok {
		return
	}
	var c voice.Control
	if !decode(w, r, &c) {
		return
	}
	state, err := v.Control(client, c)
	replyOr(w, state, err)
}

// voiceEvents streams the voice's state, levels, transcript lines, and
// requests, one JSON object per line.
func (h *handler) voiceEvents(w http.ResponseWriter, r *http.Request) {
	v, _, ok := h.voiceOwner(w, r)
	if !ok {
		return
	}
	frames, stop := v.Subscribe()
	defer stop()
	follow(r.Context(), newNDJSON(w), frames, func() any {
		return voice.PingFrame{Type: voice.FramePing}
	})
}
