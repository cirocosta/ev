package server

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"testing"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/session"
)

func TestForkHTTPExactBoundaryWithoutSourceRecovery(t *testing.T) {
	manager, dir := newManager(t)
	source, target, cwd := event.NewID(), event.NewID(), t.TempDir()
	input, turn := event.NewID(), event.NewID()
	events := []event.Event{
		{
			Type: event.TypeSession,
			Session: &event.Session{
				ID:       source,
				Cwd:      cwd,
				Settings: event.Settings{Model: "original", Permissions: event.Ask},
			},
		},
		{
			Type:  event.TypeInput,
			Input: &event.Input{ID: input, Text: "Original prompt", Mode: event.Queue},
		},
		{Type: event.TypeTurnStart, TurnStart: &event.TurnStart{ID: turn}},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.User, Text: "Original prompt"},
				Input:   input,
			},
		},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Assistant, Text: "Keep this answer"},
			},
		},
		{
			Type: event.TypeMessage,
			Message: &event.Message{
				Message: llm.Message{Role: llm.Assistant, Text: "Do not include this"},
			},
		},
	}
	var before bytes.Buffer
	for i := range events {
		events[i].Seq, events[i].Time = uint64(i+1), time.Now()
		if err := json.NewEncoder(&before).Encode(events[i]); err != nil {
			t.Fatal(err)
		}
	}
	sourcePath := filepath.Join(dir, source+".jsonl")
	if err := os.WriteFile(sourcePath, before.Bytes(), 0o600); err != nil {
		t.Fatal(err)
	}
	h := Handler(Config{Sessions: manager, Dir: cwd}, true, "")
	w := post(t, h, "/v1/sessions/"+source+"/fork", map[string]any{"id": target, "seq": 5})
	if w.Code != http.StatusOK {
		t.Fatalf("fork: %d %s", w.Code, w.Body)
	}
	var info session.Info
	if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
		t.Fatal(err)
	}
	if info.ID != target || info.Cwd != cwd || info.Status != session.StatusIdle ||
		info.Model != "original" ||
		info.Controller != "" ||
		info.Parent != nil ||
		info.Turn != "" {
		t.Fatalf("fork info: %+v", info)
	}
	after, err := os.ReadFile(sourcePath)
	if err != nil || !bytes.Equal(before.Bytes(), after) {
		t.Fatalf("fork recovered or changed the source: %v", err)
	}
	forked, err := manager.Get(target)
	if err != nil {
		t.Fatal(err)
	}
	sub, err := forked.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	var text []string
	for _, e := range sub.Replay {
		if e.Message != nil {
			text = append(text, e.Message.Text)
		}
	}
	if !slices.Equal(text, []string{"Original prompt", "Keep this answer"}) {
		t.Fatalf("history: %q", text)
	}
	if w := post(
		t,
		h,
		"/v1/sessions/"+source+"/fork",
		map[string]any{"id": target, "seq": 5},
	); w.Code != http.StatusOK {
		t.Fatalf("retry: %d %s", w.Code, w.Body)
	}
	if w := post(
		t,
		h,
		"/v1/sessions/"+source+"/fork",
		map[string]any{"id": target, "seq": 4},
	); w.Code == http.StatusOK {
		t.Fatalf("conflicting retry accepted: %s", w.Body)
	}
}

func TestForkHTTPValidation(t *testing.T) {
	manager, _ := newManager(t)
	source := event.NewID()
	if _, err := manager.Create(
		source,
		t.TempDir(),
		nil,
		event.Settings{Model: "m", Permissions: event.Ask},
		nil,
	); err != nil {
		t.Fatal(err)
	}
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	info := get(h, "/v1/info", "")
	if !bytes.Contains(info.Body.Bytes(), []byte(`"session-fork"`)) {
		t.Fatalf("missing capability: %s", info.Body)
	}
	for _, tt := range []struct {
		name, source, body, client string
		status                     int
	}{
		{"missing client", source, `{"id":"` + event.NewID() + `","seq":1}`, "", http.StatusBadRequest},
		{"invalid JSON", source, `{`, "test", http.StatusBadRequest},
		{"invalid target", source, `{"id":"../escape","seq":1}`, "test", http.StatusBadRequest},
		{"zero boundary", source, `{"id":"` + event.NewID() + `","seq":0}`, "test", http.StatusBadRequest},
		{"non-message boundary", source, `{"id":"` + event.NewID() + `","seq":1}`, "test", http.StatusBadRequest},
		{"future boundary", source, `{"id":"` + event.NewID() + `","seq":999}`, "test", http.StatusBadRequest},
		{"missing source", event.NewID(), `{"id":"` + event.NewID() + `","seq":1}`, "test", http.StatusNotFound},
	} {
		t.Run(tt.name, func(t *testing.T) {
			r := httptest.NewRequest(
				http.MethodPost,
				"/v1/sessions/"+tt.source+"/fork",
				bytes.NewBufferString(tt.body),
			)
			r.Header.Set(HeaderClient, tt.client)
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != tt.status {
				t.Fatalf("status: %d %s", w.Code, w.Body)
			}
		})
	}
}
