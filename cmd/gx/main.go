// Command gx is a coding agent whose sessions live on a server.
package main

import (
	"context"
	"os"

	"github.com/cirocosta/gx/internal/cli"
)

var version = "dev"

func main() {
	os.Exit(cli.Run(context.Background(), os.Args[1:], cli.IO{
		In: os.Stdin, Out: os.Stdout, Err: os.Stderr, Getenv: os.Getenv,
	}, version))
}
