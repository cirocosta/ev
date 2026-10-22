package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"slices"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/session"
)

func TestGoalsCapability(t *testing.T) {
	for _, tt := range []struct {
		name    string
		manager bool
		auditor bool
		audits  bool
	}{
		{name: "no manager"},
		{name: "no manager with audits", audits: true},
		{name: "no auditor", manager: true},
		{name: "audits without auditor", manager: true, audits: true},
		{name: "auditor without audits", manager: true, auditor: true},
		{name: "auditor with audits", manager: true, auditor: true, audits: true},
	} {
		t.Run(tt.name, func(t *testing.T) {
			config := Config{Audits: tt.audits}
			if tt.manager {
				deps := session.Deps{Dir: t.TempDir()}
				if tt.auditor {
					deps.AuditGoal = func(context.Context, []event.Event, event.GoalState) (*event.Verdict, error) {
						t.Fatal("capability discovery must not invoke the auditor")
						return nil, nil
					}
				}
				var err error
				config.Sessions, err = session.NewManager(deps)
				if err != nil {
					t.Fatal(err)
				}
			}
			w := httptest.NewRecorder()
			routes(config, true).ServeHTTP(w, httptest.NewRequest(http.MethodGet, "/v1/info", nil))
			if w.Code != http.StatusOK {
				t.Fatalf("status %d: %s", w.Code, w.Body)
			}
			var info Info
			if err := json.Unmarshal(w.Body.Bytes(), &info); err != nil {
				t.Fatal(err)
			}
			if slices.Contains(info.Capabilities, "goals") != tt.auditor {
				t.Fatalf("goals supported=%v, capabilities=%v", tt.auditor, info.Capabilities)
			}
		})
	}
}
