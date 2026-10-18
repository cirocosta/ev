package cli

import (
	"testing"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
)

func TestSettingsChange(t *testing.T) {
	models := server.Models{Models: []string{"a", "b"}, Efforts: server.Efforts}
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
		got, err := settingsChange(c.command, c.args, models)
		if (err != nil) != c.fails || got != c.want {
			t.Errorf("%s %v = %+v, %v", c.command, c.args, got, err)
		}
	}
	// a server that lists no models accepts any name.
	got, err := settingsChange("/model", []string{"x"}, server.Models{})
	if err != nil || got.Model != "x" {
		t.Errorf("unlisted model = %+v, %v", got, err)
	}
}
