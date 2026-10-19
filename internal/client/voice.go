package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/internal/voice"
)

// VoiceState describes the server's voice.
func (c *Client) VoiceState(ctx context.Context) (voice.State, error) {
	var state voice.State
	err := c.call(ctx, http.MethodGet, "/v1/voice", nil, &state)
	return state, err
}

// ControlVoice starts, stops, mutes, or unmutes the server's voice, which only
// the local server runs.
func (c *Client) ControlVoice(ctx context.Context, control voice.Control) (voice.State, error) {
	var state voice.State
	err := c.call(ctx, http.MethodPost, "/v1/voice", control, &state)
	return state, err
}

// FollowVoice delivers the frames of the server's voice stream to handle,
// the state first, until ctx ends, the stream breaks, or handle fails. It
// does not reconnect.
func (c *Client) FollowVoice(ctx context.Context, handle func(voice.Frame) error) error {
	return stream(ctx, c, "/v1/voice/events", func(f voice.Frame) error {
		if f.Type == voice.FramePing {
			return nil
		}
		return handle(f)
	})
}
