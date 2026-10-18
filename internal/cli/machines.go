package cli

import (
	"cmp"
	"context"
	"fmt"
	"io"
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
	found := make([]server.Machine, len(machines))
	for i, m := range machines {
		found[i] = m.Machine
	}
	return printMachines(a.io.Out, found)
}

// printMachines prints a row per machine from the facts discovery found,
// with no request of its own. The local server describes this machine.
func printMachines(out io.Writer, machines []server.Machine) error {
	w := tabwriter.NewWriter(out, 0, 4, 2, ' ', 0)
	_, _ = fmt.Fprintln(w, "MACHINE\tOS\tCPUS\tLOAD\tFREE\tRUNNING\tEV")
	for _, m := range machines {
		_, _ = fmt.Fprintf(w, "%s\t%s\t%s\t%s\n", m.Name, m.OS, hostColumns(m.Host), serves(m))
	}
	return w.Flush()
}

// hostColumns formats the CPUS, LOAD, FREE, and RUNNING columns, or
// dashes when no ev server described the machine.
func hostColumns(h *server.Host) string {
	if h == nil {
		return "-\t-\t-\t-"
	}
	free := "-"
	if bytes := cmp.Or(h.MemAvailable, h.MemTotal); bytes > 0 {
		free = fmt.Sprintf("%.1fG", float64(bytes)/(1<<30))
	}
	return fmt.Sprintf("%d\t%.1f\t%s\t%d", h.CPUs, h.Load1, free, h.Sessions.Running)
}

// serves says whether a machine runs ev.
func serves(m server.Machine) string {
	switch {
	case m.Self || m.URL != "":
		return "yes"
	case !m.Online:
		return "offline"
	default:
		return "-"
	}
}
