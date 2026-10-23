package cli

import (
	"context"
	"fmt"
	"io"
	"text/tabwriter"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/server"
)

// servers returns the machines whose ev server answered, as targets.
func (a *app) servers(machines []server.Machine) []target {
	var targets []target
	for _, m := range machines {
		if m.URL == "" && m.Unix == "" {
			continue
		}
		if c, err := client.Machine(m, a.clientID); err == nil {
			targets = append(targets, target{client: c, name: m.Name})
		}
	}
	return targets
}

func (a *app) machines(ctx context.Context, args []string) error {
	rest, err := a.parse("machines", args, nil, nil)
	if err != nil {
		return err
	}
	if len(rest) != 0 {
		return errUsage
	}
	local, err := a.local(ctx)
	if err != nil {
		return fmt.Errorf("cannot list machines: %w", err)
	}
	machines, err := local.Machines(ctx)
	if err != nil {
		return fmt.Errorf("cannot list machines: %w", err)
	}
	return printMachines(a.io.Out, machines)
}

// printMachines prints a row per machine from the facts discovery found,
// with no request of its own. The local server describes this machine.
func printMachines(out io.Writer, machines []server.Machine) error {
	w := tabwriter.NewWriter(out, 0, 4, 2, ' ', 0)
	_, _ = fmt.Fprintln(w, "MACHINE\tOS\tCPUS\tLOAD\tFREE\tRUNNING\tEV\tBUILD")
	for _, m := range machines {
		_, _ = fmt.Fprintf(
			w,
			"%s\t%s\t%s\t%s\t%s\n",
			singleLine(m.Name),
			singleLine(m.OS),
			hostColumns(m.Host),
			singleLine(serves(m)),
			machineBuild(m),
		)
	}
	return w.Flush()
}

// hostColumns formats the CPUS, LOAD, FREE, and RUNNING columns, or
// dashes when no ev server described the machine.
func hostColumns(h *server.Host) string {
	if h == nil {
		return "-\t-\t-\t-"
	}
	// macOS reports no available memory; its total is not free memory.
	free := "-"
	if h.MemAvailable > 0 {
		free = fmt.Sprintf("%.1fG", float64(h.MemAvailable)/(1<<30))
	}
	return fmt.Sprintf("%d\t%.1f\t%s\t%d", h.CPUs, h.Load1, free, h.Sessions.Running)
}

// serves says whether a machine runs ev.
func serves(m server.Machine) string {
	switch {
	case m.Diagnostic != "":
		return m.Diagnostic
	case m.Self || (m.URL != "" || m.Unix != ""):
		return "yes"
	case !m.Online:
		return "offline"
	default:
		return "-"
	}
}

func machineBuild(m server.Machine) string {
	if m.Build == "" {
		return "unknown"
	}
	return singleLine(m.Build)
}
