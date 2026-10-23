package host

import (
	"testing"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
)

func TestContextBudgets(t *testing.T) {
	for _, c := range []struct {
		name, model, config string
		window, threshold   int
	}{
		{"sol default", "gpt-6.1-sol", "", 500000, 450000},
		{"luna default", "gpt-6-luna", "", 272000, 244800},
		{"unknown default", "other", "", 128000, 0},
		{"known window override", "gpt-6.1-sol", `[{"id":"gpt-6.1-sol","context_tokens":272000}]`, 272000, 244800},
		{"known threshold override", "gpt-6-luna", `[{"id":"gpt-6-luna","auto_compact_tokens":200000}]`, 272000, 200000},
		{"known threshold capped", "gpt-6-luna", `[{"id":"gpt-6-luna","context_tokens":100000,"auto_compact_tokens":200000}]`, 100000, 90000},
		{"unknown window override", "other", `[{"id":"other","context_tokens":500000}]`, 500000, 0},
		{"unknown threshold capped", "other", `[{"id":"other","auto_compact_tokens":200000}]`, 128000, 95846},
		{"small unknown ceiling", "other", `[{"id":"other","context_tokens":1000,"auto_compact_tokens":900}]`, 1000, 600},
		{"unknown threshold override", "other", `[{"id":"other","auto_compact_tokens":50000}]`, 128000, 50000},
		{"nonpositive known overrides", "gpt-6-luna", `[{"id":"gpt-6-luna","context_tokens":-1,"auto_compact_tokens":-1}]`, 272000, 244800},
		{"zero unknown overrides", "other", `[{"id":"other","context_tokens":0,"auto_compact_tokens":0}]`, 128000, 0},
		{"unrelated model", "gpt-6-luna", `[{"id":"other","context_tokens":500000,"auto_compact_tokens":100}]`, 272000, 244800},
	} {
		t.Run(c.name, func(t *testing.T) {
			a, _ := testProviders(t, map[string]string{"models.json": c.config})
			window, threshold := a.paths.contextBudget(c.model)
			if window != c.window || threshold != c.threshold {
				t.Fatalf(
					"budget = (%d, %d), want (%d, %d)",
					window,
					threshold,
					c.window,
					c.threshold,
				)
			}
		})
	}
}

func TestRuntimeContextBudget(t *testing.T) {
	a, offered := testProviders(t, map[string]string{
		"models.json": `[{"id":"gpt-6-luna","context_tokens":300000,"auto_compact_tokens":250000}]`,
	})
	for _, c := range []struct {
		model             string
		window, threshold int
	}{
		{"gpt-6.1-sol", 500000, 450000},
		{"gpt-6-luna", 300000, 250000},
	} {
		t.Run(c.model, func(t *testing.T) {
			runtime, err := a.serviceRuntime(offered, event.Settings{Model: c.model})
			if err != nil {
				t.Fatal(err)
			}
			native := runtime.(agent.Native)
			if native.Window != c.window || native.CompactAt != c.threshold {
				t.Fatalf(
					"native budget = (%d, %d), want (%d, %d)",
					native.Window,
					native.CompactAt,
					c.window,
					c.threshold,
				)
			}
		})
	}
}
