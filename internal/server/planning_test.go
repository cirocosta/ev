package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/session"
)

type planningWaitRuntime struct{}

func (planningWaitRuntime) Run(ctx context.Context, _ agent.Turn) (llm.Usage, error) {
	<-ctx.Done()
	return llm.Usage{}, ctx.Err()
}

func TestPlanningEndpointUsesRequestIdentity(t *testing.T) {
	manager, _ := newManager(t)
	h := Handler(providersConfig(manager, t.TempDir()), true, "")
	id := event.NewID()
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create: %d %s", w.Code, w.Body)
	}
	s, err := manager.Get(id)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("test")
	path := "/v1/sessions/" + id + "/planning"
	for _, tc := range []struct {
		name, client, body string
		status             int
		code               string
	}{
		{"missing identity", "", `{"enabled":true,"client":"test"}`, http.StatusBadRequest, CodeInvalid},
		{"spoof controller", "other", `{"enabled":true,"client":"test"}`, http.StatusConflict, CodeNotController},
		{"malformed", "test", `{"enabled":`, http.StatusBadRequest, CodeInvalid},
		{"enable", "test", `{"enabled":true,"client":"other"}`, http.StatusOK, ""},
		{"disable", "test", `{"enabled":false,"client":"other"}`, http.StatusOK, ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			r := httptest.NewRequest(http.MethodPost, path, strings.NewReader(tc.body))
			r.Header.Set(HeaderClient, tc.client)
			w := httptest.NewRecorder()
			h.ServeHTTP(w, r)
			if w.Code != tc.status {
				t.Fatalf("status = %d: %s", w.Code, w.Body)
			}
			if tc.code != "" {
				var body ErrorBody
				if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
					t.Fatal(err)
				}
				if body.Code != tc.code {
					t.Fatalf("error = %+v", body)
				}
			}
		})
	}
	sub, err := s.Subscribe(0, "")
	if err != nil {
		t.Fatal(err)
	}
	defer sub.Close()
	var changes []event.PlanningChange
	for _, e := range sub.Replay {
		if e.Planning != nil {
			changes = append(changes, *e.Planning)
		}
	}
	if len(changes) != 2 || !changes[0].Enabled || changes[1].Enabled ||
		changes[0].Client != "test" ||
		changes[1].Client != "test" {
		t.Fatalf("persisted changes = %+v", changes)
	}
}

func TestPlanningEndpointBusy(t *testing.T) {
	manager, err := session.NewManager(
		session.Deps{
			Dir:     t.TempDir(),
			Runtime: func(event.Settings) (agent.Runtime, error) { return planningWaitRuntime{}, nil },
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	s, err := manager.Create(
		event.NewID(),
		t.TempDir(),
		nil,
		event.Settings{Model: "m", Permissions: event.FullAccess},
		nil,
	)
	if err != nil {
		t.Fatal(err)
	}
	s.Claim("test")
	if err := s.Submit(
		"test",
		event.Input{ID: event.NewID(), Text: "work", Mode: event.Queue},
	); err != nil {
		t.Fatal(err)
	}
	h := Handler(Config{Sessions: manager, Dir: t.TempDir()}, true, "")
	w := post(t, h, "/v1/sessions/"+s.Info().ID+"/planning", event.PlanningChange{Enabled: true})
	var body ErrorBody
	if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if w.Code != http.StatusConflict || body.Code != "busy" {
		t.Fatalf("busy = %d %+v", w.Code, body)
	}
}
