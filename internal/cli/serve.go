package cli

import (
	"cmp"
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
	"syscall"
	"time"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/bugreport"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/memory"
	"github.com/cirocosta/ev/internal/notify"
	"github.com/cirocosta/ev/internal/project"
	"github.com/cirocosta/ev/internal/providerconfig"
	"github.com/cirocosta/ev/internal/routine"
	"github.com/cirocosta/ev/internal/server"
	"github.com/cirocosta/ev/internal/session"
	"github.com/cirocosta/ev/internal/subagent"
	"github.com/cirocosta/ev/internal/tailnet"
	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/internal/typesafe"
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
	services := a.serviceStore()
	defaults, err := a.serviceDefaults(services)
	if err != nil {
		return server.Config{}, nil, err
	}
	results := routine.NewStore(filepath.Join(a.paths.State, "routines"))
	center, err := notify.New(filepath.Join(a.paths.State, "notifications.json"))
	if err != nil {
		return server.Config{}, nil, err
	}
	jev, audits := a.serviceAuditScheduler(services, results)
	audits.Done = func(r routine.Result) { center.Changed(r.Target) }
	var manager *session.Manager
	var bugScheduler *routine.Scheduler
	hooks := sessionHooks{
		bugReportWake: func(id string) { manager.NoteBugReport(id); bugScheduler.Wake() },
		changed:       changed(center, audits),
		decide:        serviceDecider(services, audits, typesafe.Client{}),
		auditGoal: func(ctx context.Context, events []event.Event, goal event.GoalState) (*event.Verdict, error) {
			return audits.CheckGoal(
				ctx,
				func(ctx context.Context) (*event.Verdict, error) { return jev.AuditGoal(ctx, events, goal) },
			)
		},
		auditAvailable: func() bool { return serviceAudits(services) },
	}
	manager, store, err := a.manager(func(s event.Settings) (agent.Runtime, error) {
		return a.serviceRuntime(services, s)
	}, daemon, hooks)
	if err != nil {
		return server.Config{}, nil, err
	}
	bugScheduler = &routine.Scheduler{
		Routines: []routine.Routine{
			&routine.Bugs{Sessions: manager, Publisher: bugreport.GitHub{}, Build: a.build},
		},
		Store:  results,
		Every:  5 * time.Second,
		Retry:  5 * time.Minute,
		Budget: 10,
		Report: a.report,
	}
	a.watch(center, manager, results)
	jobs, err := routine.LoadJobs(filepath.Join(a.paths.State, "routines.json"))
	if err != nil {
		return server.Config{}, nil, err
	}
	runs, user := a.userRoutines(jobs, results, manager, func() (event.Settings, error) {
		return a.serviceDefaults(services)
	})
	config := server.Config{
		MCPDir: a.paths.ConfigDir, MCPGetenv: a.io.Getenv,
		SSHBundleID:     a.workerBundleID,
		ProjectSettings: filepath.Join(a.paths.ConfigDir, "settings.json"),
		Sessions:        manager, Defaults: defaults, Dir: dir, Build: a.build,
		Results:          results,
		Memory:           store,
		ProviderSettings: services,
		CurrentDefaults:  func() (event.Settings, error) { return a.serviceDefaults(services) },
		CurrentProviders: func() ([]server.Provider, error) { return a.serviceCatalog(services) },
		CurrentAudits:    func() bool { return serviceAudits(services) },
		Notifications:    center,
		Routines:         &server.RoutinesConfig{Jobs: jobs, Runs: runs, Wake: user.Wake},
		Voice:            a.voiceOwner(manager, results, services),
	}
	background := []*routine.Scheduler{a.serviceLabels(services, results, store, manager), audits}
	config.Labels = refreshableLabels(center, background)
	watchProposals(center, store, background)
	return config, append(background, user, bugScheduler), nil
}

// userRoutines runs the user's routines as sessions when they are due,
// within a budget of their own; they run even when the background
// routines are off, since the user asked for them.
func (a *app) userRoutines(
	jobs *routine.Jobs,
	results *routine.Store,
	manager *session.Manager,
	defaults func() (event.Settings, error),
) (*routine.Runs, *routine.Scheduler) {
	runs := &routine.Runs{
		Jobs:    jobs,
		Store:   results,
		Recover: manager.RecoverWorkflows,
		Active:  manager.WorkflowActive,
		Seen:    manager.WorkflowSeen,
		Sources: func(ctx context.Context, job routine.Job) ([]event.WorkflowSource, error) {
			if job.Trigger.Kind == "archive" {
				return manager.ArchiveWorkflowSources(job.Trigger.Labels, job.Trigger.LearningOnly)
			}
			return (routine.Sources{}).Poll(ctx, job)
		},
		Start: func(_ context.Context, job routine.Job) (string, error) {
			settings, err := defaults()
			if err != nil {
				return "", err
			}
			return startRun(manager, settings, job)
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

// startRun starts a session for a run of job and sends its prompt.
func startRun(manager *session.Manager, defaults event.Settings, job routine.Job) (string, error) {
	settings := defaults
	settings.Model = cmp.Or(job.Model, settings.Model)
	settings.Effort = cmp.Or(job.Effort, settings.Effort)
	settings.Permissions = event.Ask
	id := job.RunID
	if id == "" {
		id = event.NewID()
		job.RunID = id
	}
	input := routine.WorkflowInput(job)
	s, err := manager.CreateRun(id, job.Cwd, os.Environ(), settings,
		&event.RoutineRun{ID: job.ID, Name: job.Name, Source: job.Source, Input: &input})
	if err != nil {
		return "", err
	}
	return id, s.RecoverWorkflowInput()
}

// manager returns the session manager of a server and its memory store,
// nil when memory is off.
// sessionHooks are what sessions call back into: the notifications'
// note of each change, and Jev's audit of a goal's turns.
type sessionHooks struct {
	bugReportWake  func(string)
	decide         tool.Decider
	changed        func(id, kind string)
	auditGoal      session.GoalAuditor
	auditAvailable func() bool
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
		BugReportWake: hooks.bugReportWake, Build: a.build,
		Projects: provisioner, ProjectSettings: filepath.Join(a.paths.ConfigDir, "settings.json"),
		Dir:       a.paths.sessions(),
		Runtime:   runtimes,
		UserHome:  a.paths.UserHome,
		ConfigDir: a.paths.ConfigDir,
		MCPGetenv: a.io.Getenv,
		Subagents: subagent.New(a.paths.socket()),
		Sessions:  subagent.New(a.paths.socket()),
		Machine:   machineName(),
		Tailnet:   daemon.Available,

		Annotations:    a.paths.annotations(a.io.Getenv),
		Memory:         store,
		Changed:        hooks.changed,
		AuditGoal:      hooks.auditGoal,
		Decide:         hooks.decide,
		AuditAvailable: hooks.auditAvailable,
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
		return sessionLabel(manager, results, id)
	}
}

func (a *app) report(err error) {
	_, _ = fmt.Fprintf(a.io.Err, "ev: %v\n", err)
}

// serviceAuditScheduler stays installed so enabling audits needs no restart.
func (a *app) serviceAuditScheduler(
	settings *providerconfig.Store,
	results *routine.Store,
) (*routine.Jev, *routine.Scheduler) {
	jev := &routine.Jev{
		Dir: a.paths.sessions(), Since: 6 * time.Hour,
		Resolve: func() (routine.Auditor, error) { return serviceAuditor(settings) },
	}
	return jev, &routine.Scheduler{
		Routines: []routine.Routine{jev}, Store: results,
		Every: 30 * time.Second, Retry: 30 * time.Minute,
		Policy: servicePolicy(settings, "decisions"), Report: a.report,
	}
}

// serviceLabels shares a text provider for labels and memory consolidation,
// not an agent runtime or the work model.
func (a *app) serviceLabels(
	settings *providerconfig.Store,
	results *routine.Store,
	store *memory.Store,
	manager *session.Manager,
) *routine.Scheduler {
	label := &routine.Label{
		Sessions: manager,
		Provider: func() (llm.Provider, error) { return a.backgroundProvider(settings) },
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
		Policy:   servicePolicy(settings, "background"),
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
