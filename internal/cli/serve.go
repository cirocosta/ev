package cli

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"net"
	"os"
	"os/signal"
	"sync"
	"syscall"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/subagent"
	"github.com/cirocosta/ev/internal/tailnet"
)

func (a *app) serve(ctx context.Context, args []string) error {
	var listen string
	reachable := a.paths.tailscale()
	_, err := a.parse("serve", args, nil, func(flags *flag.FlagSet) {
		flags.StringVar(&listen, "listen", "", "TCP address for clients with the token")
		flags.BoolVar(&reachable, "tailscale", reachable, "serve the devices of your tailnet")
	})
	if err != nil {
		return err
	}
	ctx, stop := signal.NotifyContext(ctx, os.Interrupt, syscall.SIGTERM)
	defer stop()
	signal.Ignore(syscall.SIGHUP)
	dir, err := os.Getwd()
	if err != nil {
		return err
	}
	defaults := a.paths.defaults(a.io.Getenv)
	manager, err := session.NewManager(session.Deps{
		Dir:       a.paths.sessions(),
		Provider:  a.providers(),
		Window:    a.paths.window,
		UserHome:  a.paths.UserHome,
		ConfigDir: a.paths.ConfigDir,
		Subagents: subagent.New(a.paths.socket()),
		Tailnet:   reachable,
	})
	if err != nil {
		return err
	}
	options := server.Options{
		Config: server.Config{
			Sessions: manager, Defaults: defaults, Dir: dir, Build: a.build,
		},
		Lock:   a.paths.lock(),
		Socket: a.paths.socket(),
		Listen: listen,
		Ready:  func(tailnet string) { a.announce(listen, tailnet) },
	}
	options.Tailnet = openTailnet(reachable)
	if listen != "" {
		if options.Token, err = a.paths.serverToken(); err != nil {
			return err
		}
	}
	err = server.Run(ctx, options)
	if errors.Is(err, server.ErrRunning) && listen == "" {
		// another server took the lock first; that one serves the socket.
		return nil
	}
	return err
}

// openTailnet returns the local Tailscale daemon, opened on first use, when
// the server should serve the tailnet.
func openTailnet(reachable bool) server.Tailnet {
	if !reachable {
		return nil
	}
	return &tailnet.Lazy{}
}

// announce tells the user how to connect a client to this server.
func (a *app) announce(listen, tailnet string) {
	_, _ = fmt.Fprintf(a.io.Err, "ev: serving on %s\n", a.paths.socket())
	if tailnet != "" {
		_, _ = fmt.Fprintf(a.io.Err, "ev: your tailnet devices reach this machine on %s\n", tailnet)
	}
	if listen == "" {
		return
	}
	host, port, err := net.SplitHostPort(listen)
	if err != nil {
		return
	}
	hostname, _ := os.Hostname()
	if host == "" || host == "0.0.0.0" || host == "::" {
		host = hostname
	}
	_, _ = fmt.Fprintf(a.io.Err,
		"ev: listening on %s; to connect from another machine, run there:\n"+
			"  ssh %s cat %s | ev remote add %s --url http://%s --token-stdin\n",
		listen, hostname, a.paths.token(), hostname, net.JoinHostPort(host, port))
}

// providers returns a factory of model providers, one per settings.
func (a *app) providers() func(event.Settings) (llm.Provider, error) {
	var (
		mu    sync.Mutex
		cache = make(map[event.Settings]llm.Provider)
	)
	return func(settings event.Settings) (llm.Provider, error) {
		key := event.Settings{Model: settings.Model, Effort: settings.Effort}
		mu.Lock()
		defer mu.Unlock()
		if p, ok := cache[key]; ok {
			return p, nil
		}
		p, err := llm.NewCodex(llm.CodexConfig{
			Model:     settings.Model,
			Effort:    settings.Effort,
			Home:      a.paths.ConfigDir,
			CodexHome: a.paths.CodexHome,
			Version:   a.version,
		})
		if err != nil {
			return nil, err
		}
		cache[key] = p
		return p, nil
	}
}

func (a *app) stop(ctx context.Context, args []string) error {
	if _, err := a.parse("stop", args, nil, nil); err != nil {
		return err
	}
	c := a.socketClient()
	if _, err := c.Info(ctx); err != nil {
		_, err = fmt.Fprintln(a.io.Err, "ev: no local server is running")
		return err
	}
	return a.stopLocal(ctx, c)
}
