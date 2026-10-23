package host

import (
	"context"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/typesafe"
)

func TestDecideUsesLiveSettingsCredentialsAndSharedBudget(t *testing.T) {
	_, store := serviceApp(t)
	var calls atomic.Int32
	var key atomic.Value
	key.Store("first")
	endpoint := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		calls.Add(1)
		if r.Header.Get("Authorization") != "Bearer "+key.Load().(string) {
			t.Error("stale or missing credential")
		}
		_, _ = io.WriteString(
			w,
			`{"model":"jev-1.14.0","answers":{"ready":{"type":"noul","noul":0.4}},"usage":{"input_tokens":1,"output_tokens":1}}`,
		)
	}))
	defer endpoint.Close()
	budget := &routine.Scheduler{Policy: servicePolicy(store, "decisions")}
	decide := serviceDecider(store, budget, typesafe.Client{Endpoint: endpoint.URL})
	request := typesafe.Request{
		State: "fixture",
		Questions: []typesafe.Question{
			{ID: "ready", Type: "noul", Instructions: "The evidence supports acting."},
		},
	}
	if _, err := decide(t.Context(), request); err == nil {
		t.Fatal("disabled decisions ran")
	}
	saveServices(
		t,
		store,
		func(c *providerconfig.Config) { c.Defaults.Decisions.Enabled = true; c.Defaults.Decisions.Budget = 4 },
	)
	setKey := func(value string) {
		t.Helper()
		snapshot, err := store.Read()
		if err != nil {
			t.Fatal(err)
		}
		if err := store.SetAuth(snapshot.Revision, "typesafe", "key", value); err != nil {
			t.Fatal(err)
		}
	}
	setKey("first")
	if _, err := decide(t.Context(), request); err != nil {
		t.Fatal(err)
	}
	key.Store("second")
	setKey("second")
	if _, err := decide(t.Context(), request); err != nil {
		t.Fatal(err)
	}
	// goal auditing shares the same budget; it cannot reserve a separate pool.
	if _, err := budget.CheckGoal(
		t.Context(),
		func(context.Context) (*event.Verdict, error) { return &event.Verdict{}, nil },
	); err != nil {
		t.Fatal(err)
	}
	snapshot, _ := store.Read()
	if err := store.SetAuth(snapshot.Revision, "typesafe", "logged-out", ""); err != nil {
		t.Fatal(err)
	}
	if _, err := decide(
		t.Context(),
		request,
	); err == nil ||
		!strings.Contains(err.Error(), "Settings > Providers") {
		t.Fatalf("logout error=%v", err)
	}
	setKey("second")
	if _, err := decide(
		t.Context(),
		request,
	); err == nil ||
		!strings.Contains(err.Error(), "budget") {
		t.Fatalf("budget error=%v", err)
	}
	if calls.Load() != 2 {
		t.Fatalf("HTTP calls=%d", calls.Load())
	}
}
