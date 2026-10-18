// Package cli implements the gx command. Every command is a client of a gx
// server: the local one, started on demand, or a remote one.
package cli

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"os"

	"github.com/cirocosta/gx/internal/event"
)

const usage = `gx: a coding agent whose sessions live on a server

Usage:
  gx [flags] [PROMPT]           start an interactive session
  gx ask [flags] PROMPT         run one turn and print the answer
  gx resume [flags] [ID|last]   attach to a session
  gx sessions [--remote NAME]   list sessions
  gx close [--remote NAME] ID   end a session
  gx serve [--listen ADDR]      run the server in the foreground
  gx stop                       stop the local server
  gx remote add NAME --url URL [--token-stdin] [--default]
  gx remote list | remove NAME
  gx version

Flags:
  --remote NAME          use a remote server (default: the local one)
  --cwd DIR              session directory (default: current directory;
                         for a remote server, its start directory)
  --model ID             model (default from ~/.gx/settings.json)
  --effort LEVEL         reasoning effort
  --permissions MODE     full-access (default) or ask
`

// IO holds the process streams and environment.
type IO struct {
	In     *os.File
	Out    io.Writer
	Err    io.Writer
	Getenv func(string) string
}

// app is one invocation of gx.
type app struct {
	io      IO
	paths   paths
	version string
	// build identifies this binary, so a client notices an older server.
	build string
	// clientID identifies this process to servers, which give control
	// of a session to one client at a time.
	clientID string
}

// options are the flags shared by session commands.
type options struct {
	remote      string
	cwd         string
	model       string
	effort      string
	permissions string
}

func (o *options) register(flags *flag.FlagSet) {
	flags.StringVar(&o.remote, "remote", "", "remote server name")
	flags.StringVar(&o.cwd, "cwd", "", "session directory")
	flags.StringVar(&o.model, "model", "", "model")
	flags.StringVar(&o.effort, "effort", "", "reasoning effort")
	flags.StringVar(&o.permissions, "permissions", "", "full-access or ask")
}

func (o *options) validate() error {
	switch o.permissions {
	case "", event.FullAccess, event.Ask:
		return nil
	}
	return fmt.Errorf("--permissions must be %s or %s", event.FullAccess, event.Ask)
}

// Run runs gx with args and returns its exit code.
func Run(ctx context.Context, args []string, streams IO, version string) int {
	p, err := findPaths(streams.Getenv)
	if err == nil {
		a := &app{
			io:       streams,
			paths:    p,
			version:  version,
			build:    buildID(version),
			clientID: event.NewID(),
		}
		err = a.dispatch(ctx, args)
	}
	switch {
	case err == nil:
		return 0
	case errors.Is(err, flag.ErrHelp):
		return 0
	case errors.Is(err, errUsage):
		_, _ = fmt.Fprint(streams.Err, usage)
		return 2
	case errors.Is(err, context.Canceled):
		return 130
	}
	_, _ = fmt.Fprintln(streams.Err, "gx:", err)
	var exit exitError
	if errors.As(err, &exit) {
		return int(exit)
	}
	return 1
}

var errUsage = errors.New("usage")

// exitError carries an exit code for an error that was already reported.
type exitError int

func (e exitError) Error() string { return fmt.Sprintf("exit status %d", int(e)) }

func (a *app) dispatch(ctx context.Context, args []string) error {
	if len(args) == 0 {
		return a.interactive(ctx, nil)
	}
	commands := map[string]func(context.Context, []string) error{
		"ask":      a.ask,
		"resume":   a.resume,
		"sessions": a.sessions,
		"close":    a.close,
		"serve":    a.serve,
		"stop":     a.stop,
		"remote":   a.remote,
		"version": func(context.Context, []string) error {
			_, err := fmt.Fprintln(a.io.Out, "gx", a.version)
			return err
		},
		"help": func(context.Context, []string) error {
			_, err := fmt.Fprint(a.io.Out, usage)
			return err
		},
	}
	if command, ok := commands[args[0]]; ok {
		return command(ctx, args[1:])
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
	flags := flag.NewFlagSet("gx "+name, flag.ContinueOnError)
	flags.SetOutput(a.io.Err)
	flags.Usage = func() { _, _ = fmt.Fprint(a.io.Err, usage) }
	if o != nil {
		o.register(flags)
	}
	if extra != nil {
		extra(flags)
	}
	positional, err := parseInterleaved(flags, args)
	if err != nil {
		return nil, err
	}
	if o != nil {
		if err := o.validate(); err != nil {
			return nil, err
		}
	}
	return positional, nil
}

// parseInterleaved parses flags that may follow positional arguments, as
// in "gx remote add NAME --url URL". After "--" every argument is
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
