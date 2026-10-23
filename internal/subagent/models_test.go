package subagent

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

func modelWorld(t *testing.T) *world {
	return newWorld(t, func(c *server.Config) {
		c.Defaults.Provider = "codex"
		c.Defaults.Effort = "medium"
		c.Providers = []server.Provider{
			{Name: "codex", Models: []string{"fake"}},
			{Name: "chat", Models: []string{c.Name + "-default"}},
		}
	})
}

func TestModelSelection(t *testing.T) {
	for _, machine := range []string{"", "xps"} {
		t.Run("machine="+machine, func(t *testing.T) {
			w := modelWorld(t)
			c := w.local("test")
			name := "mac"
			if machine != "" {
				c = w.xps(t, "test")
				name = "xps"
			}
			for _, tc := range []struct{ name, provider, model, effort, wantProvider, wantModel, wantEffort string }{
				{name: "defaults", wantProvider: "codex", wantModel: "fake", wantEffort: "medium"},
				{name: "provider-only", provider: "chat", wantProvider: "chat", wantModel: name + "-default", wantEffort: "medium"},
				{name: "unlisted", provider: "chat", model: "unlisted-model", effort: "high", wantProvider: "chat", wantModel: "unlisted-model", wantEffort: "high"},
				{name: "model-only", model: "another-unlisted", wantProvider: "codex", wantModel: "another-unlisted", wantEffort: "medium"},
			} {
				t.Run(tc.name, func(t *testing.T) {
					call := newCall(t, tc.name)
					req := tool.SubagentRequest{
						Task:     "hello",
						Machine:  machine,
						Provider: tc.provider,
						Model:    tc.model,
						Effort:   tc.effort,
					}
					if result := w.result(t, call, req); result.Failed {
						t.Fatal(result)
					}
					assertChildSettings(t, c, call, tc.wantProvider, tc.wantModel, tc.wantEffort)
					req.Provider, req.Model, req.Effort = "chat", "changed-model", "low"
					if result := w.result(t, call, req); result.Failed {
						t.Fatal(result)
					}
					assertChildSettings(t, c, call, tc.wantProvider, tc.wantModel, tc.wantEffort)
				})
			}
			call := newCall(t, "unknown")
			result := w.result(
				t,
				call,
				tool.SubagentRequest{Task: "hello", Machine: machine, Provider: "unknown"},
			)
			if !result.Failed || !strings.Contains(result.Text, "unknown provider") {
				t.Fatal(result)
			}
			infos, err := c.List(t.Context())
			if err != nil {
				t.Fatal(err)
			}
			for _, info := range infos {
				if info.ID == event.ChildID(call.Session, call.ID) {
					t.Fatal("unknown provider created child")
				}
			}
		})
	}
}

func TestObserveRetryAfterProviderRemoved(t *testing.T) {
	for _, machine := range []string{"", "xps"} {
		t.Run("machine="+machine, func(t *testing.T) {
			var removed atomic.Bool
			w := newWorld(t, func(c *server.Config) {
				c.Defaults.Provider = "codex"
				c.CurrentProviders = func() ([]server.Provider, error) {
					providers := []server.Provider{{Name: "codex", Models: []string{"fake"}}}
					if !removed.Load() {
						providers = append(
							providers,
							server.Provider{Name: "chat", Models: []string{"chat-model"}},
						)
					}
					return providers, nil
				}
			})
			call := newCall(t, "provider-removed")
			request := tool.SubagentRequest{
				Task:     "hello",
				Machine:  machine,
				Provider: "chat",
				Model:    "chat-model",
				Effort:   "high",
			}
			if result := w.result(t, call, request); result.Failed {
				t.Fatal(result)
			}
			removed.Store(true)
			if result := w.result(t, call, request); result.Failed {
				t.Fatal("retry rejected existing child:", result)
			}
			c := w.local("test")
			if machine != "" {
				c = w.xps(t, "test")
			}
			assertChildSettings(t, c, call, "chat", "chat-model", "high")
			if result := w.result(t, newCall(t, "new-after-removal"), request); !result.Failed ||
				!strings.Contains(result.Text, "unknown provider") {
				t.Fatal("new child accepted removed provider:", result)
			}
		})
	}
}

func assertChildSettings(
	t *testing.T,
	c *client.Client,
	call tool.Call,
	provider, model, effort string,
) {
	t.Helper()
	var state event.State
	for _, e := range events(t, c, event.ChildID(call.Session, call.ID)) {
		if err := state.Apply(e); err != nil {
			t.Fatal(err)
		}
	}
	if state.Session.Settings.Provider != provider || state.Session.Settings.Model != model ||
		state.Session.Settings.Effort != effort {
		t.Fatalf("settings = %+v; want %s/%s/%s", state.Session.Settings, provider, model, effort)
	}
}

func TestModelsDiscovery(t *testing.T) {
	w := modelWorld(t)
	for _, machine := range []string{"", "xps", "missing"} {
		call := newCall(t, "discover")
		call.ChildStarted = func(event.SubagentFacts) error { t.Fatal("discovery reported child"); return nil }
		result := w.runner.Observe(
			t.Context(),
			call,
			tool.SubagentRequest{Action: "models", Machine: machine},
		)
		if result.Facts != nil {
			t.Fatal("discovery returned delegation facts", result)
		}
		if machine == "missing" {
			if !result.Failed {
				t.Fatal(result)
			}
			continue
		}
		if result.Failed {
			t.Fatal(result)
		}
		var catalog struct {
			server.Models
			Machine string
			Note    string
		}
		if err := json.Unmarshal([]byte(result.Text), &catalog); err != nil {
			t.Fatal(err)
		}
		name := "mac"
		if machine != "" {
			name = "xps"
		}
		if catalog.Machine != name || len(catalog.Providers) != 2 ||
			catalog.Providers[1].Models[0] != name+"-default" ||
			len(catalog.Efforts) == 0 ||
			!strings.Contains(catalog.Note, "suggestions") ||
			!strings.Contains(catalog.Note, "Chat Completions ignores effort") {
			t.Fatal(result.Text)
		}
	}
	for _, c := range []*client.Client{w.local("test"), w.xps(t, "test")} {
		infos, err := c.List(t.Context())
		if err != nil || len(infos) != 0 {
			t.Fatalf("discovery created sessions: %+v, %v", infos, err)
		}
	}
}

func TestModelsDiscoveryQueryFailure(t *testing.T) {
	w := modelWorld(t)
	original := w.remote.Config.Handler
	proxy := httptest.NewServer(http.HandlerFunc(func(rw http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/v1/models" {
			http.Error(rw, "catalog unavailable", http.StatusServiceUnavailable)
			return
		}
		original.ServeHTTP(rw, r)
	}))
	defer proxy.Close()
	old := w.remote
	w.remote = proxy
	defer func() { w.remote = old }()
	result := w.runner.Observe(
		t.Context(),
		newCall(t, "discover"),
		tool.SubagentRequest{Action: "models", Machine: "xps"},
	)
	if !result.Failed || result.Facts != nil {
		t.Fatal(result)
	}
	infos, err := w.xps(t, "test").List(t.Context())
	if err != nil || len(infos) != 0 {
		t.Fatalf("sessions=%+v err=%v", infos, err)
	}
}
