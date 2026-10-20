package subagent

import (
	"context"
	"errors"
	"fmt"
	"path"

	"github.com/cirocosta/ev/internal/client"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/inference"
	"github.com/cirocosta/ev/internal/kube"
	"github.com/cirocosta/ev/internal/tool"
)

func (t *target) cleanup() {
	if t.close != nil {
		t.close()
	}
}

func (r *Runner) kubernetesTarget(
	ctx context.Context,
	call tool.Call,
	request tool.SubagentRequest,
	self string,
) (*target, error) {
	if err := r.checkKubernetes(request); err != nil {
		return nil, launchError{err}
	}
	child := event.ChildID(call.Session, call.ID)
	create := request.Action != "stop"
	if !create {
		child = request.Session
	}
	connect := func() (*kube.Connection, error) {
		if create && request.Recover {
			return r.Kubernetes.Reconnect(ctx, child)
		}
		return r.Kubernetes.Connect(ctx, child, create)
	}
	connection, err := connect()
	if errors.Is(err, kube.ErrStateLost) {
		return nil, launchError{err}
	}
	if err != nil {
		return nil, err
	}
	c, err := client.Remote(connection.URL, connection.Token, clientID(call))
	if err != nil {
		connection.Close()
		return nil, err
	}
	cwd := request.Cwd
	if cwd == "" {
		cwd = "/data/workspace"
	}
	t := &target{
		client:  c,
		machine: request.Machine,
		self:    self,
		remote:  true,
		cwd:     cwd,
		close:   connection.Close,
	}
	if create {
		t.pump = r.inferencePump(connection.URL, connection.Token, child)
	}
	return t, nil
}

func (r *Runner) inferencePump(
	url, token, child string,
) func(context.Context) (context.Context, func()) {
	return func(ctx context.Context) (context.Context, func()) {
		relay, cancel := context.WithCancelCause(ctx)
		done := make(chan struct{})
		go func() {
			defer close(done)
			r.runInferencePump(relay, cancel, url, token, child)
		}()
		return relay, func() { cancel(context.Canceled); <-done }
	}
}

func (r *Runner) runInferencePump(
	ctx context.Context,
	cancel context.CancelCauseFunc,
	url, token, child string,
) {
	err := inference.Pump(ctx, url, token, child, r.Inference)
	if ctx.Err() != nil {
		return
	}
	if err == nil {
		err = fmt.Errorf("inference relay stopped")
	}
	cancel(fmt.Errorf("inference relay: %w", err))
}

func (r *Runner) checkKubernetes(request tool.SubagentRequest) error {
	switch {
	case r.Kubernetes == nil:
		return fmt.Errorf(
			"kubernetes is not configured; use the machines tool to list placement targets",
		)
	case request.Machine != r.Kubernetes.Name():
		return fmt.Errorf(
			"kubernetes target %q is not configured; use %s",
			request.Machine,
			r.Kubernetes.Name(),
		)
	case request.Cwd != "" && !path.IsAbs(request.Cwd):
		return fmt.Errorf("cwd must be an absolute path inside the Kubernetes worker")
	case request.Action == "stop" && !event.ValidID(request.Session):
		return fmt.Errorf("kubernetes stop requires the full child session ID")
	case request.Action != "stop" && r.Inference == nil:
		return fmt.Errorf("kubernetes requires a host inference provider")
	}
	return nil
}

// launching commits the durable boundary before a Kubernetes child can run.
func (t *target) launching(call tool.Call) error {
	if t.pump != nil && call.ChildLaunching != nil {
		return call.ChildLaunching()
	}
	return nil
}
