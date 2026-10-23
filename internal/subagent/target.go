package subagent

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"path"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/sdk/go/api"
)

// launchError marks a rejected launch that cannot have created a child.
type launchError struct{ error }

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
	id := clientID(call)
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
	i := slices.IndexFunc(machines, func(m server.Machine) bool { return m.Named(request.Machine) })
	switch {
	case i < 0:
		return nil, launchError{
			fmt.Errorf("no machine %q; the machines tool lists them", request.Machine),
		}
	case machines[i].Self:
		return localTarget(local, machines[i].Name, call, request.Cwd), nil
	}
	return remoteTarget(machines[i], info.Name, id, request.Cwd)
}

// localTarget runs the child on this machine, in the parent's directory
// and environment unless cwd says otherwise.
func localTarget(c *client.Client, self string, call tool.Call, cwd string) *target {
	return &target{
		client:  c,
		machine: cmp.Or(self, "this machine"),
		self:    self,
		cwd:     tool.Resolve(call.Dir, cwd),
		env:     call.Env,
	}
}

// remoteTarget runs the child on m in an absolute cwd, or the server's
// directory; the parent's environment stays on this machine.
func remoteTarget(m server.Machine, self, id, cwd string) (*target, error) {
	if m.URL == "" && m.Unix == "" {
		return nil, fmt.Errorf("%s runs no ev server of this version", m.Name)
	}
	if cwd != "" && !path.IsAbs(cwd) {
		return nil, launchError{fmt.Errorf("cwd must be an absolute path on %s", m.Name)}
	}
	c, err := client.Machine(m, id)
	if err != nil {
		return nil, err
	}
	return &target{client: c, machine: m.Name, self: self, remote: true, cwd: cwd}, nil
}

// start creates the child and submits its task, within the silence
// limit. Both are idempotent: a retried call finds the same child, whose
// server accepts the task once. An observer may detach during startup:
// the next observation of the same call finishes it.
func (t *target) start(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
	child string,
) error {
	ctx, cancel := context.WithTimeout(ctx, silenceLimit)
	defer cancel()
	info, err := t.child(ctx, call, request, child)
	if err != nil {
		return createFailure(fmt.Errorf("cannot start a subagent on %s: %w", t.machine, err))
	}
	if info.Parent == nil || info.Parent.Session != call.Session || info.Parent.Call != call.ID {
		return launchError{fmt.Errorf("%s is not the subagent for this call", child)}
	}
	input := event.Input{ID: event.TaskInputID(child), Text: request.Task, Mode: event.Queue}
	if err := t.client.Submit(ctx, child, input); err != nil {
		// the task may have arrived before the connection failed.
		return fmt.Errorf(
			"cannot give subagent %s on %s its task: %w; it may have it already. %s",
			event.Short(child),
			t.machine,
			err,
			t.hint(child),
		)
	}
	return nil
}

// child recovers an existing session even if the current provider catalog
// rejects its historical launch settings. start still verifies ownership.
func (t *target) child(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
	child string,
) (api.SessionInfo, error) {
	info, err := t.client.Create(ctx, server.CreateRequest{
		ID:          child,
		Provider:    request.Provider,
		Model:       request.Model,
		Effort:      request.Effort,
		Cwd:         t.cwd,
		Env:         t.env,
		Permissions: call.Permissions,
		Parent:      &event.Parent{Session: call.Session, Machine: t.self, Call: call.ID},
	})
	if !client.IsCode(err, server.CodeInvalid) {
		return info, err
	}
	// only rejected settings need a lookup; ordinary launches and retries
	// must not list every session on the destination.
	infos, listErr := t.client.List(ctx)
	if listErr != nil {
		return api.SessionInfo{}, listErr
	}
	for _, existing := range infos {
		if existing.ID == child {
			return existing, nil
		}
	}
	return api.SessionInfo{}, err
}

// hint tells the model how to wait again on child.
func (t *target) hint(child string) string {
	if t.remote {
		return fmt.Sprintf("Call subagent with session=%s and machine=%s to wait again.",
			child, t.machine)
	}
	return fmt.Sprintf("Call subagent with session=%s to wait again.", child)
}

// resolve returns the full id of the child of parent that ref names: its
// full id, or the short id that results show.
func (t *target) resolve(ctx context.Context, parent, ref string) (string, error) {
	if event.ValidID(ref) {
		return ref, nil
	}
	infos, err := t.client.List(ctx)
	if err != nil {
		return "", err
	}
	var found []string
	for _, info := range infos {
		if strings.HasPrefix(info.ID, ref) && info.Parent != nil && info.Parent.Session == parent {
			found = append(found, info.ID)
		}
	}
	switch len(found) {
	case 1:
		return found[0], nil
	case 0:
		return "", fmt.Errorf("no subagent %s of this session on %s", ref, t.machine)
	}
	return "", fmt.Errorf("%s matches %d subagents; give more of the id", ref, len(found))
}

// clientID names the runner to the child's server: one client per parent
// session, so that its children accept its actions after a restart.
func clientID(call tool.Call) string {
	return "subagent-" + call.Session
}

// createFailure distinguishes definitive rejection from ambiguous transport failures.
func createFailure(err error) error {
	var rejected *client.Error
	if errors.As(err, &rejected) {
		switch rejected.Code {
		case server.CodeInvalid,
			server.CodeForbidden,
			server.CodeUnauthorized,
			server.CodeNotFound,
			server.CodeClosed,
			server.CodeNotController:
			return launchError{err}
		}
	}
	return err
}
