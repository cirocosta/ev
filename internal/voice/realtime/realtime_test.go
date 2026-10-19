package realtime

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

func TestSubscriptionCallContract(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.RequestURI() != callPath || r.Method != http.MethodPost {
			t.Errorf("request = %s %s", r.Method, r.URL.RequestURI())
		}
		for key, want := range map[string]string{
			"Content-Type": "application/json", "Authorization": "Bearer fixture",
			"ChatGPT-Account-ID": "account", "openai-alpha": "quicksilver=v2",
		} {
			if got := r.Header.Get(key); got != want {
				t.Errorf("header %s = %q, want %q", key, got, want)
			}
		}
		var body struct {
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
					AckFiller *bool  `json:"ack_filler"`
				} `json:"delegation"`
			} `json:"session"`
		}
		if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
			t.Error(err)
		}
		if body.SDP != "offer" || body.Session.Model != "gpt-live-1-codex" ||
			body.Session.Instructions != "instructions" || body.Session.Audio.Output.Voice != "maple" ||
			body.Session.Delegation.Type != "client" || body.Session.Delegation.AckFiller == nil ||
			*body.Session.Delegation.AckFiller {
			t.Errorf("unexpected subscription payload: %+v", body)
		}
		w.Header().Set("Location", "/v1/realtime/calls/rtc_fixture?region=eu")
		w.WriteHeader(http.StatusCreated)
		_, _ = fmt.Fprint(w, "answer")
	}))
	defer server.Close()
	answer, id, err := CreateCall(context.Background(), server.Client(), fixtureStore(t), "offer",
		Config{BaseURL: server.URL, Instructions: "instructions"})
	if err != nil || answer != "answer" || id != "rtc_fixture" {
		t.Fatalf("CreateCall = %q, %q, %v", answer, id, err)
	}
}

func TestCallIDFromLocation(t *testing.T) {
	for _, location := range []string{
		"/v1/realtime/calls/rtc_test", "https://api.openai.com/v1/live/rtc_test/?x=y",
		"/v1/realtime/calls/rtc_test/content",
	} {
		if got, err := callIDFromLocation(location); err != nil || got != "rtc_test" {
			t.Errorf("location %q: %q, %v", location, got, err)
		}
	}
	const id = "019eb97d-8e9a-7ff3-94b0-ea019babd5d7"
	if got, err := callIDFromLocation("/v1/realtime/calls/" + id); err != nil || got != id {
		t.Fatalf("UUID location: %q, %v", got, err)
	}
	for _, location := range []string{"", "/v1/realtime/calls", "/v1/live/rtc_", "%", "/v1/live/not-a-call", "/v1/live/019eb97d8e9a7ff394b0ea019babd5d7"} {
		if _, err := callIDFromLocation(location); err == nil {
			t.Errorf("accepted missing call ID: %q", location)
		}
	}
}

func TestInitialPromptUsesUserHistory(t *testing.T) {
	body, err := CallRequest(
		"offer",
		Config{Instructions: "trusted behavior", InitialPrompt: "read <go.mod>"},
	)
	if err != nil {
		t.Fatal(err)
	}
	var decoded struct {
		Session struct {
			Instructions string `json:"instructions"`
			InitialItems []struct {
				Type, Role string
				Content    []struct{ Type, Text string }
			} `json:"initial_items"`
		} `json:"session"`
	}
	if err := json.Unmarshal(body, &decoded); err != nil {
		t.Fatal(err)
	}
	items := decoded.Session.InitialItems
	if decoded.Session.Instructions != "trusted behavior" || len(items) != 1 ||
		items[0].Role != "user" ||
		items[0].Type != "message" ||
		len(items[0].Content) != 1 ||
		items[0].Content[0].Type != "input_text" ||
		items[0].Content[0].Text != "read <go.mod>" {
		t.Fatalf("startup payload=%s", body)
	}
}

func TestParseSubscriptionEvents(t *testing.T) {
	for _, tc := range []struct {
		raw                    string
		role, text, id, prompt string
		final                  bool
	}{
		{raw: `{"type":"input_transcript.added","item":{"text":"hello"}}`, role: RoleUser, text: "hello"},
		{raw: `{"type":"output_transcript.added","item":{"text":"hi"}}`, role: RoleAssistant, text: "hi"},
		{raw: `{"type":"turn.done","turn":{"role":"user","transcript":"hello there"}}`, role: RoleUser, text: "hello there", final: true},
		{raw: `{"type":"delegation.created","item":{"id":"d1","type":"delegation","target":"client","content":[{"type":"input_text","text":"read "},{"type":"input_text","text":"README.md"}]}}`, id: "d1", prompt: "read README.md"},
	} {
		e, err := ParseEvent([]byte(tc.raw))
		if err != nil || e.Role != tc.role || e.Text != tc.text || e.Final != tc.final ||
			e.DelegationID != tc.id ||
			e.Prompt != tc.prompt {
			t.Errorf("ParseEvent(%s) = %+v, %v", tc.raw, e, err)
		}
	}
	for _, target := range []string{"server", "responses"} {
		raw := fmt.Sprintf(
			`{"type":"delegation.created","item":{"id":"d","type":"delegation","target":%q,"content":[{"type":"input_text","text":"read file"}]}}`,
			target,
		)
		if e, err := ParseEvent([]byte(raw)); err != nil || e.Type != "" {
			t.Errorf("accepted foreign delegation: %+v, %v", e, err)
		}
	}
}

func TestCallResponseReadFailure(t *testing.T) {
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Location", "/v1/live/rtc_test")
		w.Header().Set("Content-Length", "100")
		_, _ = fmt.Fprint(w, "short")
	}))
	defer server.Close()
	_, _, err := CreateCall(
		context.Background(),
		server.Client(),
		fixtureStore(t),
		"offer",
		Config{BaseURL: server.URL},
	)
	if err == nil || !strings.Contains(err.Error(), "read Realtime call response") {
		t.Fatalf("error = %v, want body read failure", err)
	}
}

type fixtureAuth struct{}

func (fixtureAuth) Credentials(context.Context, bool) (Credentials, error) {
	return Credentials{Token: "fixture", AccountID: "account"}, nil
}
func fixtureStore(t *testing.T) TokenSource { t.Helper(); return fixtureAuth{} }
