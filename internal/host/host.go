// Package host assembles the server and process-local helpers of the ev binary.
package host

import (
	"context"
	"sync"

	"github.com/cirocosta/ev/cli"
	"github.com/cirocosta/ev/internal/catalog"
)

// IO retains the command streams used by host configuration tests.
type IO = cli.IO

// app holds the executing host's configuration and provider catalog cache.
type app struct {
	io             IO
	paths          paths
	version        string
	workerBundleID string
	build          string
	listOnce       sync.Once
	lists          func(base, id string) (catalog.Model, bool)
}

// Hooks supplies the local capabilities linked into the single ev binary.
func Hooks() cli.Host {
	return cli.Host{Serve: serve, Dictate: dictateLocal, MCPAuth: authenticateMCP}
}

func newApp(local cli.LocalContext) *app {
	return &app{
		io: local.IO,
		paths: paths{
			State: local.State, ConfigDir: local.ConfigDir,
			CodexHome: local.CodexHome, UserHome: local.UserHome,
		},
		version: local.Version, build: local.Build, workerBundleID: local.WorkerBundleID,
	}
}

func (a *app) getenv(name string) string {
	if a.io.Getenv == nil {
		return ""
	}
	return a.io.Getenv(name)
}

func serve(ctx context.Context, local cli.LocalContext, options cli.ServeOptions) error {
	return newApp(local).serve(ctx, options)
}

func dictateLocal(ctx context.Context, local cli.LocalContext) error {
	return newApp(local).dictate(ctx)
}
