package event

import (
	"strings"
	"testing"
)

func TestDiscoveryContextContainmentAndOwnership(t *testing.T) {
	for _, invalid := range []string{"none", "owner", "root", "cwd", "repository", "intent"} {
		t.Run(invalid, func(t *testing.T) {
			e := start()
			e.Seq = 1
			d := &DiscoveryContext{
				Owner:      strings.Repeat("a", 32),
				Root:       "/state/workspaces/task",
				Repository: "example.com/task",
			}
			e.Session.Cwd = d.Root + "/subdir"
			e.Session.Discovery = d
			switch invalid {
			case "owner":
				d.Owner = "../owner"
			case "root":
				d.Root = "relative"
			case "cwd":
				e.Session.Cwd = "/state/workspaces/task-other"
			case "repository":
				d.Repository = ""
			case "intent":
				e.Session.Workspace = managedStart().Session.Workspace
			}
			var state State
			err := state.Apply(e)
			if invalid != "none" {
				if err == nil {
					t.Fatal("invalid discovery accepted")
				}
				if state.Session.ID != "" {
					t.Fatal("invalid event mutated state")
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			d.Root = "/changed"
			if state.Session.Discovery.Root != "/state/workspaces/task" {
				t.Fatal("fold retained caller-owned context")
			}
			if !state.Runnable() {
				t.Fatal("inherited context incorrectly requires provisioning")
			}
		})
	}
}
