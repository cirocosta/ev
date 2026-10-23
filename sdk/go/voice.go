package client

import (
	"context"
	"net/http"

	"github.com/cirocosta/ev/sdk/go/api"
)

// VoiceState describes the server's voice.
func (c *Client) VoiceState(ctx context.Context) (api.VoiceState, error) {
	var state api.VoiceState
	err := c.call(ctx, http.MethodGet, "/v1/voice", nil, &state)
	return state, err
}

// ControlVoice starts, stops, mutes, or unmutes the server's voice, which only
// the local server runs.
func (c *Client) ControlVoice(
	ctx context.Context,
	control api.VoiceControl,
) (api.VoiceState, error) {
	var state api.VoiceState
	err := c.call(ctx, http.MethodPost, "/v1/voice", control, &state)
	return state, err
}

// FollowVoice delivers the frames of the server's voice stream to handle,
// the state first, until ctx ends, the stream breaks, or handle fails. It
// does not reconnect.
func (c *Client) FollowVoice(ctx context.Context, handle func(api.VoiceFrame) error) error {
	return stream(ctx, c, "/v1/voice/events", func(f api.VoiceFrame) error {
		if f.Type == api.VoiceFramePing {
			return nil
		}
		return handle(f)
	})
}
