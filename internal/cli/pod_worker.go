package cli

import (
	"context"
	"encoding/hex"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"syscall"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/inference"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
)

// podWorker deliberately has no local credentials, routines, or subagent
// runner. its native loop and every tool execute on the pod filesystem.
func (a *app) podWorker(ctx context.Context, args []string) error {
	var listen, tokenFile, workspace, child string
	settings := event.Settings{Permissions: event.FullAccess}
	window := defaultWindow
	rest, err := a.parse("pod-worker", args, nil, func(flags *flag.FlagSet) {
		flags.StringVar(&listen, "listen", "0.0.0.0:8080", "worker control address")
		flags.StringVar(&tokenFile, "token-file", "", "mounted worker control token")
		flags.StringVar(&workspace, "workspace", "/data/workspace", "worker workspace")
		flags.StringVar(&child, "session", "", "assigned child session ID")
		flags.StringVar(&settings.Model, "model", defaultModel, "host inference model")
		flags.StringVar(&settings.Effort, "effort", defaultEffort, "host inference effort")
		flags.IntVar(&window, "window", defaultWindow, "model context window")
	})
	if err != nil {
		return err
	}
	if len(rest) != 0 || tokenFile == "" || !event.ValidID(child) || settings.Model == "" ||
		window <= 0 {
		return errors.New(
			"pod-worker requires --session, --token-file, a model, and a positive window",
		)
	}
	token, err := workerToken(tokenFile)
	if err != nil {
		return err
	}
	if !filepath.IsAbs(workspace) {
		return errors.New("pod-worker --workspace must be absolute")
	}
	if err := os.MkdirAll(workspace, 0o700); err != nil {
		return err
	}
	mailbox := inference.New(settings.Model)
	manager, err := a.workerManager(mailbox, window)
	if err != nil {
		return err
	}
	defer func() { _ = manager.Shutdown() }()
	ctx, cancel := signal.NotifyContext(ctx, os.Interrupt, syscall.SIGTERM)
	defer cancel()
	return server.Run(ctx, server.Options{
		Config: server.Config{
			Sessions: manager, Defaults: settings, Dir: workspace, Build: a.build,
			Providers: []server.Provider{{Name: codexName, Models: []string{settings.Model}}},
			Inference: mailbox.Handler(), WorkerSession: child,
		},
		Lock: a.paths.lock(), Socket: a.paths.socket(), Listen: listen, Token: token,
		Ready: func(string) { _, _ = fmt.Fprintln(a.io.Err, "ev: pod worker ready") },
	})
}

func (a *app) workerManager(mailbox *inference.Mailbox, window int) (*session.Manager, error) {
	return session.NewManager(session.Deps{
		Dir: a.paths.sessions(), UserHome: a.paths.UserHome, ConfigDir: a.paths.ConfigDir,
		Runtime: func(settings event.Settings) (agent.Runtime, error) {
			if settings.Model != mailbox.Model() {
				return nil, errors.New("pod worker model is fixed by the parent server")
			}
			return agent.Native{Provider: mailbox, Window: window}, nil
		},
	})
}

func workerToken(path string) (string, error) {
	file, err := os.Open(path)
	if err != nil {
		return "", fmt.Errorf("read worker token: %w", err)
	}
	defer func() { _ = file.Close() }()
	data, err := io.ReadAll(io.LimitReader(file, 256))
	if err != nil {
		return "", err
	}
	token := strings.TrimSpace(string(data))
	decoded, err := hex.DecodeString(token)
	if err != nil || len(decoded) != 32 {
		return "", errors.New("worker token must contain 32 hex-encoded bytes")
	}
	return token, nil
}
