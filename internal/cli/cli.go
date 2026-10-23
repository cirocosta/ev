// Package cli implements the ev command. Session commands are clients of an ev
// server: the local one, started on demand, or a remote one.
package cli

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"
	"os/exec"
	"sync"

	"github.com/cirocosta/ev/internal/catalog"
	"github.com/cirocosta/ev/internal/event"
)

const usage = `ev: a coding agent whose sessions live on a server

Usage:
  ev [flags] [PROMPT]           start an interactive session
  ev ask [flags] PROMPT         run one turn and print the answer
  ev resume [flags] [ID|last]   attach to a session
  ev sessions [--remote NAME] [--project ALIAS]
                               list sessions; optionally filter by repository key
  ev projects [--remote NAME]  list the selected server's configured projects
  ev projects show ALIAS [--remote NAME]
                               show one configured project
  ev mcp list [--connect] [--remote NAME] [--cwd DIR]
  ev mcp show NAME | add NAME FILE | remove NAME | enable NAME | disable NAME
  ev mcp trust approve|reject NAME FINGERPRINT
  ev mcp auth NAME | logout NAME (local only)
  ev machines                   list the machines of your tailnet
  ev view [open ID]             open ev-view, the native session viewer
  ev view DIR [--resume ID]     new local directory session, or explicit resume
  ev close [--remote NAME] [--keep-workspace|--discard-workspace] ID
                               archive history and release its managed workspace
  ev serve [--listen ADDR]      run the server in the foreground
  ev stop                       stop the local server
  ev restart                    stop the local server and start this build
  ev remote add NAME --url URL [--token-stdin] [--default]
  ev remote list | remove NAME
  ev version | --version | -v

Flags:
  --remote NAME          use the server of a tailnet machine or a saved
                         remote (default: the local one)
  --cwd DIR              session directory (default: current directory;
                         for a remote server, its start directory)
  --provider NAME        configured connection on the executing machine
                         (Settings > Providers)
  --model ID             model of the provider (default from
                         Settings > Defaults, else the provider's default)
  --effort LEVEL         reasoning effort
  --permissions MODE     full-access (default) or ask

Projects:
  --project ALIAS        create a new workspace; mutually exclusive with --cwd
                         with ev sessions: filter sessions by repository key
  --base BRANCH          remote base branch override (requires --project)
  --project-retry ID     retry with the original target and saved request;
                         no creation overrides

  Project creation and retry require an interactive terminal with ev;
  not supported by ev ask, ev resume, or piped/redirected prompts.
`

// IO holds the process streams and environment.
type IO struct {
	In     *os.File
	Out    io.Writer
	Err    io.Writer
	Getenv func(string) string
}

// app is one invocation of ev.
type app struct {
	io             IO
	paths          paths
	version        string
	workerBundleID string
	// build identifies this binary, so a client notices an older server.
	build string
	// clientID identifies this process to servers, which give control
	// of a session to one client at a time.
	clientID string
	listOnce sync.Once
	// lists describes models through a provider's live list, fetched
	// once per base for the app's lifetime.
	lists func(base, id string) (catalog.Model, bool)
}

// getenv reads the environment, tolerating a missing lookup in tests.
func (a *app) getenv(name string) string {
	if a.io.Getenv == nil {
		return ""
	}
	return a.io.Getenv(name)
}

// options are the flags shared by session commands.
type options struct {
	project      string
	base         string
	projectRetry string
	present      map[string]bool
	remote       string
	cwd          string
	provider     string
	model        string
	effort       string
	permissions  string
}

func (o *options) register(flags *flag.FlagSet) {
	flags.StringVar(&o.project, "project", "", "configured project alias")
	flags.StringVar(&o.base, "base", "", "remote base branch (requires --project)")
	flags.StringVar(&o.projectRetry, "project-retry", "", "retry the saved project request id")
	flags.StringVar(&o.remote, "remote", "", "remote server name")
	flags.StringVar(&o.cwd, "cwd", "", "session directory")
	flags.StringVar(&o.provider, "provider", "", "configured provider connection")
	flags.StringVar(&o.model, "model", "", "model")
	flags.StringVar(&o.effort, "effort", "", "reasoning effort")
	flags.StringVar(&o.permissions, "permissions", "", "full-access or ask")
}

func (o *options) validate() error {
	if o.permissions == "" || event.ValidPermissions(o.permissions) {
		return nil
	}
	return fmt.Errorf("--permissions must be %s or %s", event.FullAccess, event.Ask)
}

// Run runs ev with args and returns its exit code.
func Run(ctx context.Context, args []string, streams IO, version string) int {
	return RunWithBundle(ctx, args, streams, version, "")
}

// RunWithBundle runs ev with the installed worker bundle identity.
func RunWithBundle(ctx context.Context, args []string, streams IO, version, bundleID string) int {
	p, err := findPaths(streams.Getenv)
	if err == nil {
		a := &app{
			io:             streams,
			paths:          p,
			version:        version,
			workerBundleID: bundleID,
			build:          buildID(version),
			clientID:       event.NewID(),
		}
		err = a.dispatch(ctx, args)
	}
	var exit *exec.ExitError
	switch {
	case err == nil:
		return 0
	case errors.As(err, &exit):
		// a command ev ran, such as ev-view, already said what failed.
		return exit.ExitCode()
	case errors.Is(err, flag.ErrHelp):
		return 0
	case errors.Is(err, errUsage):
		writeUsageError(streams.Err, err)
		return 2
	case errors.Is(err, context.Canceled):
		return 130
	}
	_, _ = fmt.Fprintln(streams.Err, "ev:", err)
	return 1
}

var errUsage = errors.New("usage")

func (a *app) dispatch(ctx context.Context, args []string) error {
	if len(args) == 0 {
		return a.interactive(ctx, nil)
	}
	switch args[0] {
	case "--version", "-version", "-v":
		// every engineer tries these before reading the usage.
		args = append([]string{"version"}, args[1:]...)
	}
	commands := map[string]func(context.Context, []string) error{
		"ask":      a.ask,
		"resume":   a.resume,
		"sessions": a.sessions,
		"projects": a.projects,
		"mcp":      a.mcp,
		"machines": a.machines,
		"close":    a.close,
		"serve":    a.serve,
		"stop":     a.stop,
		"restart":  a.restart,
		"remote":   a.remote,
		"view":     a.view,
		"dictate":  a.dictate,
		"version": func(context.Context, []string) error {
			_, err := fmt.Fprintln(a.io.Out, "ev", a.version)
			return err
		},
		"help": func(context.Context, []string) error {
			_, err := fmt.Fprint(a.io.Out, usage)
			return err
		},
	}
	if command, ok := commands[args[0]]; ok {
		err := command(ctx, args[1:])
		if errors.Is(err, errUsage) {
			var detail *usageError
			if !errors.As(err, &detail) {
				return &usageError{command: args[0]}
			}
		}
		return err
	}
	return a.interactive(ctx, args)
}

// parse parses flags of a command into o, which may be nil.
func (a *app) parse(
	name string,
	args []string,
	o *options,
	extra func(*flag.FlagSet),
) ([]string, error) {
	flags := flag.NewFlagSet("ev "+name, flag.ContinueOnError)
	flags.SetOutput(io.Discard)
	flags.Usage = func() {}
	if o != nil {
		o.register(flags)
	}
	if extra != nil {
		extra(flags)
	}
	positional, err := parseInterleaved(flags, args)
	if errors.Is(err, flag.ErrHelp) {
		_, _ = fmt.Fprint(a.io.Err, commandUsage(name))
		return nil, err
	}
	if err != nil {
		return nil, &usageError{command: name, message: err.Error()}
	}
	if o != nil {
		o.present = map[string]bool{}
		flags.Visit(func(f *flag.Flag) { o.present[f.Name] = true })
		if err := o.validateProject(name); err != nil {
			return nil, err
		}
		if err := o.validate(); err != nil {
			return nil, err
		}
	}
	return positional, nil
}

// parseInterleaved parses flags that may follow positional arguments, as
// in "ev remote add NAME --url URL". After "--" every argument is
// positional.
func parseInterleaved(flags *flag.FlagSet, args []string) ([]string, error) {
	var positional []string
	for {
		if err := flags.Parse(args); err != nil {
			return nil, err
		}
		rest := flags.Args()
		consumed := len(args) - len(rest)
		if len(rest) == 0 || (consumed > 0 && args[consumed-1] == "--") {
			return append(positional, rest...), nil
		}
		positional = append(positional, rest[0])
		args = rest[1:]
	}
}

// buildID identifies the running binary by version, size, and time, so
// that a rebuilt binary is told apart from the one a server runs.
func buildID(version string) string {
	exe, err := os.Executable()
	if err != nil {
		return version
	}
	info, err := os.Stat(exe)
	if err != nil {
		return version
	}
	return fmt.Sprintf("%s-%d-%d", version, info.Size(), info.ModTime().UnixNano())
}
