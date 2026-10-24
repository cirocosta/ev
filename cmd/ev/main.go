// Command ev is a coding agent whose sessions live on a server.
package main

import (
	"context"
	"os"

	"github.com/cirocosta/ev/cli"
	"github.com/cirocosta/ev/internal/host"
)

var (
	version        = "dev"
	workerBundleID string
)

func main() {
	os.Exit(cli.RunWithHost(context.Background(), os.Args[1:], cli.IO{
		In: os.Stdin, Out: os.Stdout, Err: os.Stderr, Getenv: os.Getenv,
	}, version, workerBundleID, host.Hooks()))
}
