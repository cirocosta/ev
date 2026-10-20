package cli

import (
	"cmp"
	"context"
	"encoding/json"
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

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/notify"
	"github.com/cirocosta/ev/internal/project"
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
	config, routines, err := a.serverConfig(dir, daemon)
	if err != nil {
		return err
	}
	options := server.Options{
		Config:     config,
		Background: routines,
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

// serverConfig builds what a server runs: its sessions, the routines
// that work in its background, and the notifications that follow both.
func (a *app) serverConfig(
	dir string,
	daemon *tailnet.Daemon,
) (server.Config, []*routine.Scheduler, error) {
	codex := a.codex()
	settings := a.paths.routines(a.io.Getenv)
	offered := a.providers(codex, settings.Model)
	defaults, err := resolve(offered, a.paths.defaults(a.io.Getenv))
	if err != nil {
		return server.Config{}, nil, err
	}
	results := routine.NewStore(filepath.Join(a.paths.State, "routines"))
	center, err := notify.New(filepath.Join(a.paths.State, "notifications.json"))
	if err != nil {
		return server.Config{}, nil, err
	}
	jev, audits := a.audits(settings, results)
	var auditGoal session.GoalAuditor
	if audits != nil {
		audits.Done = func(r routine.Result) { center.Changed(r.Target) }
		auditGoal = jev.AuditGoal
	}
	hooks := sessionHooks{changed: changed(center, audits), auditGoal: auditGoal}
	manager, store, err := a.manager(runtimes(offered), daemon, hooks)
	if err != nil {
		return server.Config{}, nil, err
	}
	a.watch(center, manager, results)
	jobs, err := routine.LoadJobs(filepath.Join(a.paths.State, "routines.json"))
	if err != nil {
		return server.Config{}, nil, err
	}
	runs, user := a.userRoutines(jobs, results, manager, defaults)
	config := server.Config{
		MCPDir: a.paths.ConfigDir, MCPGetenv: a.io.Getenv,
		ProjectSettings: filepath.Join(a.paths.ConfigDir, "settings.json"),
		Sessions:        manager, Defaults: defaults, Dir: dir, Build: a.build,
		Results:       results,
		Memory:        store,
		Providers:     catalog(offered, defaults),
		Notifications: center,
		Audits:        audits != nil,
		Routines:      &server.RoutinesConfig{Jobs: jobs, Runs: runs, Wake: user.Wake},
		Voice:         a.voiceOwner(manager, results),
	}
	background := a.schedulers(settings, results, codex, audits, store, manager)
	config.Labels = refreshableLabels(center, background)
	watchProposals(center, store, background)
	return config, append(background, user), nil
}

// userRoutines runs the user's routines as sessions when they are due,
// within a budget of their own; they run even when the background
// routines are off, since the user asked for them.
func (a *app) userRoutines(
	jobs *routine.Jobs,
	results *routine.Store,
	manager *session.Manager,
	defaults event.Settings,
) (*routine.Runs, *routine.Scheduler) {
	runs := &routine.Runs{
		Jobs:  jobs,
		Store: results,
		Start: func(_ context.Context, job routine.Job) (string, error) {
			return startRun(manager, defaults, job)
		},
	}
	return runs, &routine.Scheduler{
		Routines: []routine.Routine{runs},
		Store:    results,
		Every:    30 * time.Second,
		Retry:    30 * time.Minute,
		Budget:   userRoutineBudget,
		Report:   a.report,
	}
}

// userRoutineBudget bounds the runs of all user routines in an hour.
const userRoutineBudget = 30

// runClient names the client that starts the sessions of routines.
const runClient = "routine"

// startRun starts a session for a run of job and sends its prompt.
func startRun(manager *session.Manager, defaults event.Settings, job routine.Job) (string, error) {
	settings := defaults
	settings.Model = cmp.Or(job.Model, settings.Model)
	settings.Effort = cmp.Or(job.Effort, settings.Effort)
	id := event.NewID()
	s, err := manager.CreateRun(id, job.Cwd, os.Environ(), settings,
		&event.RoutineRun{ID: job.ID, Name: job.Name})
	if err != nil {
		return "", err
	}
	input := event.Input{ID: event.NewID(), Text: job.Prompt, Mode: event.Queue}
	return id, s.Submit(runClient, input)
}

// manager returns the session manager of a server and its memory store,
// nil when memory is off.
// sessionHooks are what sessions call back into: the notifications'
// note of each change, and Jev's audit of a goal's turns.
type sessionHooks struct {
	changed   func(id, kind string)
	auditGoal session.GoalAuditor
}

func (a *app) manager(
	runtimes func(event.Settings) (agent.Runtime, error),
	daemon *tailnet.Daemon,
	hooks sessionHooks,
) (*session.Manager, *memory.Store, error) {
	store, err := a.memoryStore()
	if err != nil {
		return nil, nil, err
	}
	// a broken managed directory disables projects, not the server: cwd
	// sessions keep working and project creation says why it cannot.
	provisioner, err := project.NewProvisioner(filepath.Join(a.paths.State, "managed"))
	if err != nil {
		_, _ = fmt.Fprintf(a.io.Err, "ev: configured projects are disabled: %v\n", err)
		provisioner = nil
	}
	manager, err := session.NewManager(session.Deps{
		Projects: provisioner, ProjectSettings: filepath.Join(a.paths.ConfigDir, "settings.json"),
		Dir:       a.paths.sessions(),
		Runtime:   runtimes,
		UserHome:  a.paths.UserHome,
		ConfigDir: a.paths.ConfigDir,
		MCPGetenv: a.io.Getenv,
		Subagents: subagent.New(a.paths.socket()),
		Tailnet:   daemon.Available,

		Annotations: a.paths.annotations(a.io.Getenv),
		Memory:      store,
		Changed:     hooks.changed,
		AuditGoal:   hooks.auditGoal,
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

// proposals tells the notifications what memory's consolidation
// proposes for the user to decide.
func proposals(center *notify.Center, store *memory.Store) {
	open := store.Proposals()
	if len(open) == 0 {
		center.Proposals(0, "", "", notify.Target{})
		return
	}
	newest := open[len(open)-1]
	target := notify.Target{Session: newest.Session, Machine: store.Machine}
	if newest.Session == "" && newest.Level == event.LevelProject {
		target.Repo = newest.Scope
	}
	center.Proposals(len(open), newest.ID, newest.Reason, target)
}

// watchProposals keeps the notification of memory's proposals as the
// consolidation routine leaves them; nothing without memory.
func watchProposals(center *notify.Center, store *memory.Store, background []*routine.Scheduler) {
	if store == nil {
		return
	}
	proposals(center, store)
	for _, b := range background {
		b.Done = chain(b.Done, func(r routine.Result) {
			if r.Routine == routine.ConsolidateName {
				proposals(center, store)
			}
		})
	}
}

// refreshableLabels returns the scheduler of labels, the first of the
// background ones, nil when routines are off; a label it writes tells
// the notifications, which show session titles.
func refreshableLabels(center *notify.Center, background []*routine.Scheduler) *routine.Scheduler {
	if len(background) == 0 {
		return nil
	}
	labels := background[0]
	labels.Done = chain(labels.Done, func(r routine.Result) {
		if r.Routine == routine.LabelName {
			center.Changed(r.Target)
		}
	})
	return labels
}

// chain calls both hooks of a result, either of which may be nil.
func chain(first, then func(routine.Result)) func(routine.Result) {
	return func(r routine.Result) {
		if first != nil {
			first(r)
		}
		then(r)
	}
}

// changed tells the notifications of each change of a session, and
// wakes Jev's audits when a turn ends.
func changed(center *notify.Center, audits *routine.Scheduler) func(id, kind string) {
	return func(id, kind string) {
		center.Changed(id)
		if audits != nil && kind == event.TypeTurnEnd {
			audits.Wake()
		}
	}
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

// watch has the notifications read what routines wrote of a session,
// and look again at a session when Jev judges it.
func (a *app) watch(center *notify.Center, manager *session.Manager, results *routine.Store) {
	center.Sessions = manager
	center.Report = a.report
	center.Verdict = func(id string) *event.Verdict {
		result, _ := results.Get(routine.JevName, id)
		return routine.LastVerdict(result)
	}
	center.Label = func(id string) *event.Label {
		result, err := results.Get(routine.LabelName, id)
		if err != nil || result == nil || len(result.Data) == 0 {
			return nil
		}
		var label event.Label
		if json.Unmarshal(result.Data, &label) != nil {
			return nil
		}
		return &label
	}
}

func (a *app) report(err error) {
	_, _ = fmt.Fprintf(a.io.Err, "ev: %v\n", err)
}

// audits is the scheduler of Jev's completion audits, or nil when they
// are off. It has a budget of its own, so labels never wait for it.
func (a *app) audits(settings routines, results *routine.Store) (*routine.Jev, *routine.Scheduler) {
	if !settings.Jev.On {
		return nil, nil
	}
	keyFile := settings.Jev.KeyFile
	jev := &routine.Jev{
		Dir:   a.paths.sessions(),
		Key:   func() (string, error) { return routine.ReadKey(keyFile) },
		Since: 6 * time.Hour,
	}
	return jev, &routine.Scheduler{
		Routines: []routine.Routine{jev},
		Store:    results,
		Every:    30 * time.Second,
		Retry:    30 * time.Minute,
		Budget:   settings.Jev.Budget,
		Report:   a.report,
	}
}

// schedulers are the background routines: labels, and Jev's audits when
// they are on; none when routines are off.
func (a *app) schedulers(
	settings routines,
	results *routine.Store,
	providers func(event.Settings) (llm.Provider, error),
	audits *routine.Scheduler,
	store *memory.Store,
	manager *session.Manager,
) []*routine.Scheduler {
	if settings.Off {
		return nil
	}
	out := []*routine.Scheduler{a.labels(settings, results, providers, store, manager)}
	if audits != nil {
		out = append(out, audits)
	}
	return out
}

// labels runs the label routine, and memory's consolidation when the
// server keeps memory.
func (a *app) labels(
	settings routines,
	results *routine.Store,
	providers func(event.Settings) (llm.Provider, error),
	store *memory.Store,
	manager *session.Manager,
) *routine.Scheduler {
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
		Report:   a.report,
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

// codex returns a factory of Codex model providers, one per settings.
func (a *app) codex() func(event.Settings) (llm.Provider, error) {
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
