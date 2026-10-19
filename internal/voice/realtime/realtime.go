// Package realtime implements the ChatGPT subscription WebRTC and sideband protocol.
// Wire and media mechanisms derive from Maple commit 8df85d3.
package realtime

import (
	"bytes"
	"context"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"slices"
	"strings"
	"time"
)

// DefaultModel and the following constants define subscription defaults and events.
const (
	DefaultModel           = "gpt-live-1-codex"
	DefaultVoice           = "maple"
	DefaultBaseURL         = "https://chatgpt.com/backend-api/codex"
	EventMalformed         = "protocol.malformed"
	EventOutputAudio       = "output_audio"
	EventDelegationCreated = "delegation.created"
	EventError             = "error"
	EventTransportClosed   = "transport.closed"
	EventSpeechStarted     = "input_audio_buffer.speech_started"
	RoleUser               = "user"
	RoleAssistant          = "assistant"
	callPath               = "/realtime/calls?intent=quicksilver&architecture=avas"
)

// Credentials authenticate one subscription request.
type Credentials struct {
	Token     string
	AccountID string
}

// TokenSource obtains credentials; force asks for a refresh after the
// service rejected the previous ones.
type TokenSource interface {
	Credentials(ctx context.Context, force bool) (Credentials, error)
}

// Config selects subscription session properties. Endpoint overrides accept only
// loopback hosts. Trace runs on the reader and must return promptly without
// calling Session methods; raw events can contain sensitive conversation data.
type Config struct {
	Model, Voice, BaseURL, Instructions, InitialPrompt string
	SidebandURL                                        string
	// UserAgent names the client in requests.
	UserAgent string
	Trace     func(json.RawMessage)
}

// Event carries normalized transcripts, delegations, lifecycle events, or audio.
// Audio contains one 20 ms, 24 kHz PCM16 little-endian mono frame.
type Event struct {
	Type, Role, Text, DelegationID, Prompt string
	Cause                                  error
	TranscriptID, ItemID                   string
	Audio                                  []byte
	// AudioEpoch identifies the output generation. Speech-start carries the new
	// epoch; decoded frames retain their pre-decode epoch.
	AudioEpoch uint64
	Final      bool
}

func (c Config) normalized() Config {
	if c.Model == "" {
		c.Model = DefaultModel
	}
	if c.Voice == "" {
		c.Voice = DefaultVoice
	}
	if c.BaseURL == "" {
		c.BaseURL = DefaultBaseURL
	}
	if c.UserAgent == "" {
		c.UserAgent = "cirocosta/ev"
	}
	return c
}

type inputTextContent struct {
	Type string `json:"type"`
	Text string `json:"text"`
}

type callRequestBody struct {
	SDP     string `json:"sdp"`
	Session struct {
		Model        string `json:"model"`
		Instructions string `json:"instructions"`
		Audio        struct {
			Output struct {
				Voice string `json:"voice"`
			} `json:"output"`
		} `json:"audio"`
		Delegation struct {
			Type      string `json:"type"`
			AckFiller bool   `json:"ack_filler"`
		} `json:"delegation"`
		InitialItems []callMessage `json:"initial_items,omitempty"`
	} `json:"session"`
}
type callMessage struct {
	Type    string             `json:"type"`
	Role    string             `json:"role"`
	Content []inputTextContent `json:"content"`
}

// CallRequest encodes the subscription AVAS call payload, not the public API.
func CallRequest(offer string, c Config) ([]byte, error) {
	c = c.normalized()
	voice, err := ResolveVoice(c.Voice)
	if err != nil {
		return nil, err
	}
	var body callRequestBody
	body.SDP = offer
	body.Session.Model = c.Model
	body.Session.Instructions = c.Instructions
	body.Session.Audio.Output.Voice = voice
	body.Session.Delegation.Type = "client"
	if c.InitialPrompt != "" {
		body.Session.InitialItems = []callMessage{
			{"message", RoleUser, []inputTextContent{{"input_text", c.InitialPrompt}}},
		}
	}
	return json.Marshal(body)
}

func loopback(u *url.URL) bool {
	ip := net.ParseIP(u.Hostname())
	return u.Hostname() == "localhost" || ip != nil && ip.IsLoopback()
}

func validateEndpoint(raw, production string, schemes ...string) error {
	u, err := url.Parse(raw)
	if err != nil || u.Host == "" || u.User != nil || u.Fragment != "" || u.RawQuery != "" ||
		!slices.Contains(schemes, u.Scheme) {
		return errors.New("invalid realtime endpoint")
	}
	if raw != production && !loopback(u) {
		return errors.New("realtime endpoint override must use loopback")
	}
	return nil
}

func (c Config) validate() error {
	if c.Model != DefaultModel {
		return errors.New("realtime requires the subscription gpt-live-1-codex model")
	}
	if err := validateEndpoint(c.BaseURL, DefaultBaseURL, "http", "https"); err != nil {
		return err
	}
	if c.SidebandURL != "" {
		return validateEndpoint(c.SidebandURL, "", "ws", "wss")
	}
	return nil
}

func authHeaders(h http.Header, c Credentials, agent string) {
	h.Set("Authorization", "Bearer "+c.Token)
	h.Set("ChatGPT-Account-ID", c.AccountID)
	h.Set("openai-alpha", "quicksilver=v2")
	h.Set("originator", "ev")
	h.Set("User-Agent", agent)
	h.Set("x-oai-attestation", `{"v":1,"s":1}`)
}

// CreateCall exchanges a complete SDP offer for an answer and call ID. A 401
// forces exactly one credential refresh. Redirects are rejected.
func CreateCall(
	ctx context.Context,
	client *http.Client,
	auth TokenSource,
	offer string,
	c Config,
) (string, string, error) {
	c = c.normalized()
	if err := c.validate(); err != nil {
		return "", "", err
	}
	if auth == nil {
		return "", "", errors.New("realtime token source is required")
	}
	body, err := CallRequest(offer, c)
	if err != nil {
		return "", "", err
	}
	ctx, cancel := context.WithTimeout(ctx, 30*time.Second)
	defer cancel()
	client = noRedirectClient(client)
	for attempt := 0; attempt < 2; attempt++ {
		resp, err := sendCall(ctx, client, auth, c, body, attempt > 0)
		if err != nil {
			return "", "", err
		}
		if resp.StatusCode == http.StatusUnauthorized && attempt == 0 {
			_ = resp.Body.Close()
			continue
		}
		return readCallAnswer(resp)
	}
	return "", "", errors.New("realtime unauthorized after credential refresh")
}

func noRedirectClient(client *http.Client) *http.Client {
	if client == nil {
		client = http.DefaultClient
	}
	safe := *client
	safe.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	return &safe
}

func sendCall(
	ctx context.Context,
	client *http.Client,
	auth TokenSource,
	c Config,
	body []byte,
	force bool,
) (*http.Response, error) {
	credential, err := auth.Credentials(ctx, force)
	if err != nil {
		return nil, fmt.Errorf("realtime credential: %w", err)
	}
	req, err := http.NewRequestWithContext(
		ctx,
		http.MethodPost,
		strings.TrimRight(c.BaseURL, "/")+callPath,
		bytes.NewReader(body),
	)
	if err != nil {
		return nil, err
	}
	authHeaders(req.Header, credential, c.UserAgent)
	req.Header.Set("Content-Type", "application/json")
	resp, err := client.Do(req)
	if err != nil {
		return nil, fmt.Errorf("realtime call: %w", err)
	}
	return resp, nil
}

func readCallAnswer(resp *http.Response) (string, string, error) {
	defer func() { _ = resp.Body.Close() }()
	if resp.StatusCode < 200 || resp.StatusCode >= 300 {
		return "", "", fmt.Errorf("realtime call failed: HTTP %d", resp.StatusCode)
	}
	data, err := io.ReadAll(io.LimitReader(resp.Body, (1<<20)+1))
	if err != nil {
		return "", "", fmt.Errorf("read Realtime call response: %w", err)
	}
	if len(data) > 1<<20 {
		return "", "", errors.New("realtime answer exceeds size limit")
	}
	id, err := callIDFromLocation(resp.Header.Get("Location"))
	if err != nil {
		return "", "", err
	}
	return string(data), id, nil
}

func callIDFromLocation(location string) (string, error) {
	u, err := url.Parse(location)
	if err != nil || location == "" {
		return "", errors.New("realtime call response has no call ID")
	}
	for _, part := range slices.Backward(strings.Split(u.Path, "/")) {
		if validCallID(part) {
			return part, nil
		}
	}
	return "", errors.New("realtime call response has no call ID")
}

func validCallID(part string) bool {
	if strings.HasPrefix(part, "rtc_") && len(part) > 4 {
		return true
	}
	if len(part) != 36 || part[8] != '-' || part[13] != '-' || part[18] != '-' || part[23] != '-' {
		return false
	}
	_, err := hex.DecodeString(strings.ReplaceAll(part, "-", ""))
	return err == nil
}

type wireEvent struct {
	Type, Reason, Role, Text, Transcript, Delta string
	ItemID                                      string `json:"item_id"`
	Item                                        struct {
		ID, Type, Target, Text string
		Content                []inputTextContent
	}
	Turn       struct{ ID, Role, Transcript string }
	Delegation struct{ ID, Target, Input, Prompt string }
	Error      struct{ Message string }
}

// ParseEvent normalizes subscription transcripts and client-addressed delegations.
func ParseEvent(raw []byte) (Event, error) {
	var v wireEvent
	if err := json.Unmarshal(raw, &v); err != nil {
		return Event{}, err
	}
	e := v.transcriptEvent()
	if v.Type == EventDelegationCreated && !v.applyDelegation(&e) {
		return Event{}, nil
	}
	return e, nil
}

func (v wireEvent) transcriptEvent() Event {
	e := Event{Type: v.Type, Role: v.Role, Text: v.Text, TranscriptID: v.ItemID}
	if e.TranscriptID == "" && v.Item.Type != "delegation" {
		e.TranscriptID = v.Item.ID
	}
	e.ItemID = e.TranscriptID
	if e.Text == "" {
		e.Text = v.Transcript
	}
	if e.Text == "" {
		e.Text = v.Delta
	}
	v.applyTranscript(&e)
	if v.Type == "input_transcript.added" || v.Type == "output_transcript.added" {
		e.TranscriptID = ""
	}
	return e
}

func transcriptKind(kind string) (role string, final bool) {
	switch kind {
	case "conversation.input_transcript.delta",
		"conversation.item.input_audio_transcription.delta",
		"input_transcript.added":
		return RoleUser, false
	case "conversation.input_transcript.turn_marked",
		"conversation.item.input_audio_transcription.completed":
		return RoleUser, true
	case "conversation.output_transcript.delta",
		"response.text.delta",
		"response.output_text.delta",
		"response.output_audio_transcript.delta",
		"output_transcript.added":
		return RoleAssistant, false
	case "response.text.done", "response.output_text.done", "response.output_audio_transcript.done":
		return RoleAssistant, true
	default:
		return "", false
	}
}

func (v wireEvent) applyTranscript(e *Event) {
	role, final := transcriptKind(v.Type)
	if role != "" {
		e.Role, e.Final = role, final
		if !final && e.Text == "" {
			e.Text = v.Item.Text
		}
	}
	switch v.Type {
	case "session.closed":
		e.Text = v.Reason
	case "turn.done":
		e.Role, e.Text, e.Final, e.TranscriptID = v.Turn.Role, v.Turn.Transcript, true, v.Turn.ID
	case EventError:
		if e.Text == "" {
			e.Text = v.Error.Message
		}
	}
}

func (v wireEvent) applyDelegation(e *Event) bool {
	if v.Item.Type == "delegation" {
		return v.applyItemDelegation(e)
	}
	if v.Delegation.Target != "" && v.Delegation.Target != "client" {
		return false
	}
	e.DelegationID, e.Prompt = v.Delegation.ID, v.Delegation.Input
	if e.Prompt == "" {
		e.Prompt = v.Delegation.Prompt
	}
	return true
}

func (v wireEvent) applyItemDelegation(e *Event) bool {
	if v.Item.Target != "client" || v.Item.ID == "" {
		return false
	}
	e.DelegationID = v.Item.ID
	for _, content := range v.Item.Content {
		if content.Type == "input_text" {
			e.Prompt += content.Text
		}
	}
	return strings.TrimSpace(e.Prompt) != ""
}
