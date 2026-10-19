package cli

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"net"
	"os"
	"os/exec"
	"os/signal"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/routine"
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
	var daemon *tailnet.Daemon
	if reachable {
		daemon = &tailnet.Daemon{}
	}
	defaults := a.paths.defaults(a.io.Getenv)
	providers := a.providers()
	manager, store, err := a.manager(providers, daemon)
	if err != nil {
		return err
	}
	results := routine.NewStore(filepath.Join(a.paths.State, "routines"))
	options := server.Options{
		Config: server.Config{
			Sessions: manager, Defaults: defaults, Dir: dir, Build: a.build,
			Results: results, Memory: store,
			Models: a.paths.models(defaults, a.paths.routines(a.io.Getenv).Model),
		},
		Routines: a.scheduler(results, providers, store, manager),
		Report: func(err error) {
			_, _ = fmt.Fprintf(a.io.Err, "ev: %v\n", err)
		},
		Lock:   a.paths.lock(),
		Socket: a.paths.socket(),
		Listen: listen,
		Ready:  func(tailnet string) { a.announce(listen, tailnet) },
	}
	if daemon != nil {
		options.Tailnet = daemon
	}
	if listen != "" {
		if options.Token, err = a.paths.serverToken(ctx); err != nil {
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

// manager returns the session manager of a server and its memory store,
// nil when memory is off.
func (a *app) manager(
	providers func(event.Settings) (llm.Provider, error),
	daemon *tailnet.Daemon,
) (*session.Manager, *memory.Store, error) {
	store, err := a.memoryStore()
	if err != nil {
		return nil, nil, err
	}
	manager, err := session.NewManager(session.Deps{
		Dir:       a.paths.sessions(),
		Provider:  providers,
		Window:    a.paths.window,
		UserHome:  a.paths.UserHome,
		ConfigDir: a.paths.ConfigDir,
		Subagents: subagent.New(a.paths.socket()),
		Tailnet:   daemon.Available,

		Annotations: a.paths.annotations(a.io.Getenv),
		Memory:      store,
	})
	return manager, store, err
}

// memoryStore opens the machine and project facts under the state
// directory, or returns nil when memory is off.
func (a *app) memoryStore() (*memory.Store, error) {
	if !a.paths.memory(a.io.Getenv) {
		return nil, nil
	}
	return memory.Open(filepath.Join(a.paths.State, "memory"), machineName())
}

// machineName names this machine in the facts it writes: on macOS the
// local host name, which stays put while the DHCP host name changes
// with the network; elsewhere the host name.
func machineName() string {
	name, _ := os.Hostname()
	if runtime.GOOS == "darwin" {
		if out, err := exec.Command("scutil", "--get", "LocalHostName").Output(); err == nil {
			name = strings.TrimSpace(string(out))
		}
	}
	name, _, _ = strings.Cut(strings.ToLower(name), ".")
	return name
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

// scheduler runs the background routines, or is nil when they are off.
func (a *app) scheduler(
	results *routine.Store,
	providers func(event.Settings) (llm.Provider, error),
	store *memory.Store,
	manager *session.Manager,
) *routine.Scheduler {
	settings := a.paths.routines(a.io.Getenv)
	if settings.Off {
		return nil
	}
	label := &routine.Label{
		Dir: a.paths.sessions(),
		Provider: func() (llm.Provider, error) {
			return providers(event.Settings{Model: settings.Model, Effort: "low"})
		},
		// every session gets a label; older ones only once, within the
		// budget, newest first.
		Since: 30 * 24 * time.Hour,
	}
	routines := []routine.Routine{label}
	if store != nil {
		routines = append(routines, &routine.Consolidate{
			Store:    store,
			Sessions: func() []routine.SessionFacts { return loadedFacts(manager) },
			Provider: label.Provider,
		})
	}
	return &routine.Scheduler{
		Routines: routines,
		Store:    results,
		Every:    30 * time.Second,
		Wait:     2 * time.Minute,
		Retry:    30 * time.Minute,
		Budget:   settings.Budget,
		Report: func(err error) {
			_, _ = fmt.Fprintf(a.io.Err, "ev: %v\n", err)
		},
	}
}

// loadedFacts lists the facts of the loaded sessions for consolidation.
func loadedFacts(manager *session.Manager) []routine.SessionFacts {
	var out []routine.SessionFacts
	for _, s := range manager.LoadedFacts() {
		out = append(out, routine.SessionFacts{ID: s.ID, Project: s.Project, Facts: s.Facts})
	}
	return out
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
