package cli

import (
	"context"
	"flag"
	"fmt"
)

// LocalContext contains invocation inputs for bundled process-local features.
// Paths and build identity are resolved by the CLI before a hook runs.
type LocalContext struct {
	State          string
	ConfigDir      string
	CodexHome      string
	UserHome       string
	IO             IO
	Version        string
	Build          string
	WorkerBundleID string
}

// ServeOptions contains explicit server flags; nil Tailscale keeps its setting.
type ServeOptions struct {
	Listen    string
	Tailscale *bool
}

// MCPAuthOptions identifies one authentication action on the execution host.
type MCPAuthOptions struct {
	Action  string
	Name    string
	Cwd     string
	OpenURL func(string) error
}

// Host supplies the bundled executable's process-local capabilities.
// Session operations use the public HTTP client independently of these hooks.
type Host struct {
	Serve   func(context.Context, LocalContext, ServeOptions) error
	Dictate func(context.Context, LocalContext) error
	MCPAuth func(context.Context, LocalContext, MCPAuthOptions) error
}

func (a *app) localContext() LocalContext {
	return LocalContext{
		State: a.paths.State, ConfigDir: a.paths.ConfigDir,
		CodexHome: a.paths.CodexHome, UserHome: a.paths.UserHome,
		IO: a.io, Version: a.version, Build: a.build, WorkerBundleID: a.workerBundleID,
	}
}

func missingHost(capability string) error {
	return fmt.Errorf(
		"%s requires the bundled ev executable; install ev and run this command there",
		capability,
	)
}

func (a *app) serve(ctx context.Context, args []string) error {
	var options ServeOptions
	var reachable bool
	var parsed *flag.FlagSet
	_, err := a.parse("serve", args, nil, func(flags *flag.FlagSet) {
		parsed = flags
		flags.StringVar(&options.Listen, "listen", "", "TCP address for clients with the token")
		flags.BoolVar(&reachable, "tailscale", false, "serve the devices of your tailnet")
	})
	if err != nil {
		return err
	}
	parsed.Visit(func(f *flag.Flag) {
		if f.Name == "tailscale" {
			options.Tailscale = &reachable
		}
	})
	if a.host.Serve == nil {
		return missingHost("server startup")
	}
	return a.host.Serve(ctx, a.localContext(), options)
}
