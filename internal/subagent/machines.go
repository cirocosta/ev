package subagent

import (
	"cmp"
	"context"
	"fmt"
	"strings"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

// Machines describes the machines that can run subagents, one block per
// machine, from the local server's discovery. Without a tailnet it
// describes this machine alone.
func (r *Runner) Machines(ctx context.Context, call tool.Call) (string, error) {
	local := client.Socket(r.socket, clientID(call))
	machines, err := local.Machines(ctx)
	if client.IsCode(err, server.CodeNotFound) {
		info, err := local.Check(ctx)
		if err != nil {
			return "", err
		}
		machines = []server.Machine{{Name: info.Name, Online: true, Self: true, Host: info.Host}}
	} else if err != nil {
		return "", err
	}
	var b strings.Builder
	for _, m := range machines {
		describe(&b, m)
	}
	if r.Kubernetes != nil {
		fmt.Fprintf(
			&b,
			"%s\n  Kubernetes worker; isolated filesystem, empty workspace /data/workspace; host-local inference; no host files or environment inherited\n",
			r.Kubernetes.Name(),
		)
	}
	return b.String(), nil
}

// describe writes the name line and the facts line of one machine.
func describe(b *strings.Builder, m server.Machine) {
	name := cmp.Or(m.Name, "this machine")
	if m.Self && m.Name != "" {
		name += " (this machine)"
	}
	fmt.Fprintf(b, "%s\n  %s\n", name, facts(m))
}

func facts(m server.Machine) string {
	h := m.Host
	switch {
	case !m.Online:
		return "offline"
	case h == nil && (m.Self || m.URL != ""):
		return "no host facts"
	case h == nil && m.OS == "":
		return "no ev server of this version"
	case h == nil:
		return m.OS + ", no ev server of this version"
	}
	return fmt.Sprintf("%s/%s, %s, load %.1f, %s, %s, dir %s",
		h.OS, h.Arch, plural(h.CPUs, "CPU"), h.Load1, memory(h),
		plural(h.Sessions.Running+h.Sessions.Approval, "running session"), h.Dir)
}

// memory reports available memory, or the total where the system does not
// report what is available.
func memory(h *server.Host) string {
	const gib = 1 << 30
	if h.MemAvailable > 0 {
		return fmt.Sprintf("%.1f GiB free", float64(h.MemAvailable)/gib)
	}
	return fmt.Sprintf("%.1f GiB memory", float64(h.MemTotal)/gib)
}

func plural(n int, noun string) string {
	if n == 1 {
		return fmt.Sprintf("1 %s", noun)
	}
	return fmt.Sprintf("%d %ss", n, noun)
}
