package realtime

import (
	"encoding/json"
	"strings"
	"testing"
)

func TestSubscriptionVoiceResolution(t *testing.T) {
	for _, name := range subscriptionVoices {
		voice, err := ResolveVoice(strings.ToUpper(name))
		if err != nil || voice != name {
			t.Fatalf("resolve %q = %q, %v", name, voice, err)
		}
	}
	for _, name := range []string{"cov", " COV ", "Cove"} {
		body, err := CallRequest("offer", Config{Voice: name})
		if err != nil {
			t.Fatal(err)
		}
		var request callRequestBody
		if err := json.Unmarshal(body, &request); err != nil {
			t.Fatal(err)
		}
		if request.Session.Audio.Output.Voice != "cove" {
			t.Fatalf("voice %q sent as %q", name, request.Session.Audio.Output.Voice)
		}
	}
}

func TestUnknownVoiceDoesNotConnect(t *testing.T) {
	for _, name := range []string{"covv", "unknown", "map", "alloy", "Cove; rm"} {
		call, err := Connect(t.Context(), nil, nil, Config{Voice: name})
		if call != nil || err == nil || !strings.Contains(err.Error(), "choose from:") {
			t.Fatalf("connect %q = %v, %v", name, call, err)
		}
		if _, err := CallRequest("offer", Config{Voice: name}); err == nil {
			t.Fatalf("unknown voice %q encoded", name)
		}
	}
}

func TestTranscriptItemIdentity(t *testing.T) {
	for _, tc := range []struct {
		raw, id string
	}{
		{`{"type":"input_transcript.added","item":{"id":"fragment1","type":"input_transcript","text":"Invite cov"}}`, ""},
		{`{"type":"output_transcript.added","item":{"id":"fragment2","type":"output_transcript","text":"Checking"}}`, ""},
		{`{"type":"turn.done","turn":{"id":"u1","role":"user","transcript":"Invite Cove"}}`, "u1"},
		{`{"type":"conversation.item.input_audio_transcription.delta","item_id":"u1","delta":"Invite cov"}`, "u1"},
		{`{"type":"conversation.item.input_audio_transcription.completed","item_id":"u1","transcript":"Invite Cove"}`, "u1"},
		{`{"type":"response.output_audio_transcript.delta","item_id":"a1","delta":"Checking"}`, "a1"},
	} {
		e, err := ParseEvent([]byte(tc.raw))
		if err != nil || e.TranscriptID != tc.id {
			t.Errorf(
				"ParseEvent(%s) identity = %q, %v; want %q",
				tc.raw,
				e.TranscriptID,
				err,
				tc.id,
			)
		}
	}
}
