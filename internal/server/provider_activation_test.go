package server

import (
	"encoding/json"
	"net/http"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/session"
)

func TestAuditSettingInvalidatesCachedSessionListing(t *testing.T) {
	manager, err := session.NewManager(
		session.Deps{
			Dir: filepath.Join(t.TempDir(), "sessions"),
			Runtime: func(event.Settings) (agent.Runtime, error) {
				return agent.Native{Provider: &script{}, Window: 100000}, nil
			},
		},
	)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = manager.Shutdown() })
	var enabled atomic.Bool
	config := Config{
		Sessions:      manager,
		Defaults:      event.Settings{Model: "script", Permissions: event.FullAccess},
		Dir:           t.TempDir(),
		Results:       routine.NewStore(t.TempDir()),
		CurrentAudits: enabled.Load,
	}
	h := Handler(config, true, "")
	id := event.NewID()
	if w := post(t, h, "/v1/sessions", CreateRequest{ID: id}); w.Code != http.StatusOK {
		t.Fatalf("create=%d %s", w.Code, w.Body)
	}
	if w := post(t, h, "/v1/sessions/"+id+"/claim", struct{}{}); w.Code != http.StatusOK {
		t.Fatalf("claim=%d %s", w.Code, w.Body)
	}
	if w := post(
		t,
		h,
		"/v1/sessions/"+id+"/input",
		event.Input{ID: event.NewID(), Text: "hello", Mode: event.Queue},
	); w.Code != http.StatusOK {
		t.Fatalf("input=%d %s", w.Code, w.Body)
	}
	waitFor(t, "finished turn", func() bool {
		var infos []session.Info
		if err := json.Unmarshal(listWith(h, "").Body.Bytes(), &infos); err != nil {
			t.Fatal(err)
		}
		return len(infos) == 1 && infos[0].Ended != nil
	})
	before := listWith(h, "")
	enabled.Store(true)
	after := listWith(h, before.Header().Get("ETag"))
	fresh := listWith(Handler(config, true, ""), "")
	if after.Code != http.StatusOK || after.Body.String() != fresh.Body.String() {
		t.Fatalf(
			"audit enable did not refresh listing: status=%d cached=%s fresh=%s",
			after.Code,
			after.Body,
			fresh.Body,
		)
	}
	enabled.Store(false)
	disabled := listWith(h, after.Header().Get("ETag"))
	if disabled.Code != http.StatusOK || disabled.Body.String() != before.Body.String() {
		t.Fatalf(
			"audit disable did not refresh listing: status=%d body=%s",
			disabled.Code,
			disabled.Body,
		)
	}
}
