package client

import (
	"context"
	"encoding/json"
	"io"
	"net/http"
	"time"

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
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	request, err := c.request(ctx, http.MethodGet, "/v1/voice/events", nil)
	if err != nil {
		return err
	}
	response, err := c.stream.Do(request)
	if err != nil {
		return err
	}
	defer func() { _ = response.Body.Close() }()
	if response.StatusCode != http.StatusOK {
		data, _ := io.ReadAll(io.LimitReader(response.Body, maxResponse))
		return responseError(response.StatusCode, data)
	}
	watchdog := time.AfterFunc(silence, cancel)
	defer watchdog.Stop()
	decoder := json.NewDecoder(response.Body)
	for {
		var f voice.Frame
		if err := decoder.Decode(&f); err != nil {
			return err
		}
		watchdog.Reset(silence)
		if f.Type == voice.FramePing {
			continue
		}
		if err := handle(f); err != nil {
			return err
		}
	}
}
