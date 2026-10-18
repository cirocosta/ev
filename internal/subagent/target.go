package subagent

import (
	"cmp"
	"context"
	"fmt"
	"path"
	"path/filepath"
	"strings"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
)

// target is the server a child runs on and how to start it there.
type target struct {
	client *client.Client
	// machine names the child's machine in results.
	machine string
	// self is this machine's tailnet name, empty without Tailscale.
	self   string
	remote bool
	cwd    string
	env    []string
}

// target resolves where request runs. No machine, or this machine's name,
// means the local server; another name is looked up through the local
// server's discovery.
func (r *Runner) target(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
) (*target, error) {
	id := "subagent-" + call.Session
	local := client.Socket(r.socket, id)
	info, err := local.Check(ctx)
	if err != nil {
		return nil, fmt.Errorf("cannot reach the local ev server: %w", err)
	}
	if request.Machine == "" || strings.EqualFold(request.Machine, info.Name) {
		return localTarget(local, info.Name, call, request.Cwd), nil
	}
	machines, err := local.Machines(ctx)
	if err != nil {
		return nil, fmt.Errorf("cannot list machines: %w", err)
	}
	m, ok := byName(machines, request.Machine)
	switch {
	case !ok:
		return nil, fmt.Errorf("no machine %q; the machines tool lists them", request.Machine)
	case m.Self:
		return localTarget(local, m.Name, call, request.Cwd), nil
	}
	return remoteTarget(m, info.Name, id, request.Cwd)
}

// localTarget runs the child on this machine, in the parent's directory
// and environment unless cwd says otherwise.
func localTarget(c *client.Client, self string, call tool.Call, cwd string) *target {
	switch {
	case cwd == "":
		cwd = call.Dir
	case !filepath.IsAbs(cwd) && call.Dir != "":
		cwd = filepath.Join(call.Dir, cwd)
	}
	return &target{
		client:  c,
		machine: cmp.Or(self, "this machine"),
		self:    self,
		cwd:     cwd,
		env:     call.Env,
	}
}

// remoteTarget runs the child on m in an absolute cwd, or the server's
// directory; the parent's environment stays on this machine.
func remoteTarget(m server.Machine, self, id, cwd string) (*target, error) {
	if m.URL == "" {
		return nil, fmt.Errorf("%s runs no ev server of this version", m.Name)
	}
	if cwd != "" && !path.IsAbs(cwd) {
		return nil, fmt.Errorf("cwd must be an absolute path on %s", m.Name)
	}
	c, err := client.Remote(m.URL, "", id)
	if err != nil {
		return nil, err
	}
	return &target{client: c, machine: m.Name, self: self, remote: true, cwd: cwd}, nil
}

// byName finds a machine by its name or DNS name, ignoring case.
func byName(machines []server.Machine, name string) (server.Machine, bool) {
	for _, m := range machines {
		if strings.EqualFold(m.Name, name) ||
			strings.EqualFold(strings.TrimSuffix(m.DNS, "."), strings.TrimSuffix(name, ".")) {
			return m, true
		}
	}
	return server.Machine{}, false
}

// start creates the child and submits its task. Both are idempotent: a
// retried call finds the same child, whose server accepts the task once.
// An interrupt does not cut them short, so that the child either has its
// task and can be interrupted, or does not run at all.
func (t *target) start(ctx context.Context, call tool.Call, task, child string) error {
	ctx, cancel := context.WithTimeout(context.WithoutCancel(ctx), silenceLimit)
	defer cancel()
	_, err := t.client.Create(ctx, server.CreateRequest{
		ID:          child,
		Cwd:         t.cwd,
		Env:         t.env,
		Permissions: call.Permissions,
		Parent:      &event.Parent{Session: call.Session, Machine: t.self, Call: call.ID},
	})
	if err != nil {
		return fmt.Errorf("cannot start a subagent on %s: %w", t.machine, err)
	}
	input := event.Input{ID: event.TaskInputID(child), Text: task, Mode: event.Queue}
	if err := t.client.Submit(ctx, child, input); err != nil {
		return fmt.Errorf(
			"cannot give subagent %s on %s its task: %w",
			short(child),
			t.machine,
			err,
		)
	}
	return nil
}

// hint tells the model how to wait again on child.
func (t *target) hint(child string) string {
	if t.remote {
		return fmt.Sprintf("Call subagent with session=%s and machine=%s to wait again.",
			child, t.machine)
	}
	return fmt.Sprintf("Call subagent with session=%s to wait again.", child)
}
