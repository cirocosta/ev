package cli

import (
	"context"
	"fmt"
	"strings"
	"text/tabwriter"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/server"
)

// machine is a device of the tailnet and, when it runs one, its ev server.
type machine struct {
	server.Machine
	// client is nil when no ev server answered.
	client *client.Client
}

// discover lists the devices of the tailnet, as the local server finds
// them. It fails when Tailscale does not run here.
func (a *app) discover(ctx context.Context) ([]machine, error) {
	local, err := a.local(ctx)
	if err != nil {
		return nil, err
	}
	found, err := local.Machines(ctx)
	if err != nil {
		return nil, err
	}
	machines := make([]machine, len(found))
	for i, m := range found {
		machines[i].Machine = m
		if m.URL != "" {
			machines[i].client, _ = client.Remote(m.URL, "", a.clientID)
		}
	}
	return machines, nil
}

// byName finds the machine called name.
func byName(machines []machine, name string) (machine, bool) {
	for _, m := range machines {
		if strings.EqualFold(m.Name, name) || strings.EqualFold(m.DNS, name) {
			return m, true
		}
	}
	return machine{}, false
}

// servers returns the machines whose ev server answered, as targets.
func servers(machines []machine) []target {
	var targets []target
	for _, m := range machines {
		if m.client != nil {
			targets = append(targets, target{client: m.client, name: m.Name})
		}
	}
	return targets
}

func (a *app) machines(ctx context.Context, args []string) error {
	if _, err := a.parse("machines", args, nil, nil); err != nil {
		return err
	}
	machines, err := a.discover(ctx)
	if err != nil {
		return fmt.Errorf("cannot list machines: %w", err)
	}
	w := tabwriter.NewWriter(a.io.Out, 0, 4, 2, ' ', 0)
	_, _ = fmt.Fprintln(w, "MACHINE\tOS\tEV")
	for _, m := range machines {
		_, _ = fmt.Fprintf(w, "%s\t%s\t%s\n", m.Name, m.OS, a.describe(ctx, m))
	}
	return w.Flush()
}

// describe says whether a machine runs ev, and how many sessions it has.
func (a *app) describe(ctx context.Context, m machine) string {
	c := m.client
	switch {
	case m.Self:
		c = a.socketClient()
	case !m.Online:
		return "offline"
	case c == nil:
		return "-"
	}
	infos, err := c.List(ctx)
	if err != nil {
		return "-"
	}
	open := 0
	for _, info := range infos {
		if info.Status != "closed" {
			open++
		}
	}
	if open == 1 {
		return "running, 1 open session"
	}
	return fmt.Sprintf("running, %d open sessions", open)
}
