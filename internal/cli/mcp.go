package cli

import (
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"os"

	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/server"
)

type mcpOptions struct {
	remote, cwd string
	connect     bool
}

func (a *app) mcp(ctx context.Context, args []string) error {
	var o mcpOptions
	rest, err := a.parse("mcp", args, nil, func(f *flag.FlagSet) {
		f.StringVar(&o.remote, "remote", "", "remote server name")
		f.StringVar(&o.cwd, "cwd", "", "execution-server directory")
		f.BoolVar(&o.connect, "connect", false, "explicitly connect and inspect catalogs")
	})
	if err != nil {
		return err
	}
	if err = validateMCPCommand(rest, o); err != nil {
		return err
	}
	if o.remote == "" && o.cwd == "" {
		if o.cwd, err = os.Getwd(); err != nil {
			return err
		}
	}
	if rest[0] == "auth" || rest[0] == "logout" {
		return a.mcpAuth(ctx, o, rest)
	}
	return a.mcpManagement(ctx, o, rest)
}

func validateMCPCommand(args []string, o mcpOptions) error {
	if len(args) == 0 {
		return errUsage
	}
	counts := map[string]int{
		"list":    1,
		"show":    2,
		"add":     3,
		"remove":  2,
		"enable":  2,
		"disable": 2,
		"trust":   4,
		"auth":    2,
		"logout":  2,
	}
	if counts[args[0]] != len(args) {
		return errUsage
	}
	if o.connect && args[0] != "list" {
		return errors.New("--connect requires mcp list")
	}
	if args[0] == "trust" && args[1] != "approve" && args[1] != "reject" {
		return errUsage
	}
	if (args[0] == "auth" || args[0] == "logout") && o.remote != "" {
		return errors.New(
			"MCP auth and logout require a terminal on the execution host; do not use --remote",
		)
	}
	return nil
}

func (a *app) mcpAuth(ctx context.Context, o mcpOptions, args []string) error {
	auth := mcp.Auth{
		Config: mcp.Config{ProfileDir: a.paths.ConfigDir, Workspace: o.cwd},
		Getenv: a.io.Getenv,
	}
	if a.io.In != nil {
		auth.Paste = a.io.In
	}
	if args[0] == "logout" {
		return auth.Logout(ctx, args[1])
	}
	err := auth.Login(ctx, args[1], func(address string) error {
		_, err := fmt.Fprintf(a.io.Out, "Open this URL to sign in:\n%s\n\n"+
			"If the browser runs on another machine, its last page fails to load:\n"+
			"paste that page's address here and press Enter.\n", address)
		return err
	})
	if err == nil {
		_, err = fmt.Fprintf(a.io.Out, "Signed in to %s.\n", args[1])
	}
	return err
}

func (a *app) mcpManagement(ctx context.Context, o mcpOptions, args []string) error {
	request, err := mcpRequest(args)
	if err != nil {
		return err
	}
	t, err := a.connect(ctx, &options{remote: o.remote})
	if err != nil {
		return err
	}
	var result any
	switch args[0] {
	case "list":
		result, err = t.client.MCPList(ctx, o.cwd, o.connect)
	case "show":
		result, err = t.client.MCPShow(ctx, o.cwd, args[1])
	default:
		// a mutation succeeds quietly, like other ev commands.
		return t.client.MCPMutate(ctx, o.cwd, request)
	}
	if err != nil {
		return err
	}
	return json.NewEncoder(a.io.Out).Encode(result)
}

func mcpRequest(args []string) (server.MCPMutation, error) {
	r := server.MCPMutation{Action: args[0]}
	if len(args) > 1 {
		r.Name = args[1]
	}
	switch args[0] {
	case "trust":
		r.Action = args[1]
		r.Name = args[2]
		r.Fingerprint = args[3]
	case "add":
		r.File = args[2]
	}
	return r, nil
}
