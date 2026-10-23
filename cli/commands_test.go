package cli

import (
	"testing"

	evapi "github.com/cirocosta/ev/sdk/go/api"
	"github.com/cirocosta/ev/sdk/go/event"
)

func TestSettingsChange(t *testing.T) {
	models := evapi.Models{
		Models:  []string{"a", "b"},
		Efforts: []string{"minimal", "low", "medium", "high"},
	}
	for _, c := range []struct {
		command string
		args    []string
		want    event.Change
		fails   bool
	}{
		{command: "/model", args: []string{"b"}, want: event.Change{Model: "b"}},
		{command: "/effort", args: []string{"high"}, want: event.Change{Effort: "high"}},
		{command: "/model", args: []string{"c"}, fails: true},
		{command: "/effort", args: []string{"b"}, fails: true},
		{command: "/model", fails: true},
		{command: "/model", args: []string{"a", "b"}, fails: true},
	} {
		got, err := settingsChange(c.command, c.args, models, event.Settings{})
		if (err != nil) != c.fails || got != c.want {
			t.Errorf("%s %v = %+v, %v", c.command, c.args, got, err)
		}
	}
	// a server that lists no models accepts any name.
	got, err := settingsChange("/model", []string{"x"}, evapi.Models{}, event.Settings{})
	if err != nil || got.Model != "x" {
		t.Errorf("unlisted model = %+v, %v", got, err)
	}
}

func TestProviderChange(t *testing.T) {
	models := evapi.Models{Providers: []evapi.Provider{
		{Name: "codex", Models: []string{"a", "b"}},
		{Name: "claude", Models: []string{"default", "opus"}},
	}}
	codex := event.Settings{Model: "a"}
	claude := event.Settings{Provider: "claude", Model: "opus"}
	for _, c := range []struct {
		command string
		args    []string
		current event.Settings
		want    event.Change
		fails   bool
	}{
		{"/provider", []string{"claude"}, codex, event.Change{Provider: "claude", Model: "default"}, false},
		{"/provider", []string{"claude", "opus"}, codex, event.Change{Provider: "claude", Model: "opus"}, false},
		{"/provider", []string{"claude", "b"}, codex, event.Change{}, true},
		{"/provider", []string{"nope"}, codex, event.Change{}, true},
		{"/provider", nil, codex, event.Change{}, true},
		// the provider of sessions that name none keeps their model.
		{"/provider", []string{"codex"}, codex, event.Change{Model: "a"}, false},
		{"/provider", []string{"claude"}, claude, event.Change{Model: "opus"}, false},
		{"/provider", []string{"codex"}, claude, event.Change{Provider: "codex", Model: "a"}, false},
		{"/model", []string{"default"}, claude, event.Change{Model: "default"}, false},
		{"/model", []string{"b"}, claude, event.Change{}, true},
		{"/model", []string{"opus"}, codex, event.Change{}, true},
	} {
		got, err := settingsChange(c.command, c.args, models, c.current)
		if (err != nil) != c.fails || got != c.want {
			t.Errorf("%s %v on %+v = %+v, %v", c.command, c.args, c.current, got, err)
		}
	}
}
