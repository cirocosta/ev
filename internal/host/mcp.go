package host

import (
	"context"

	"github.com/cirocosta/ev/cli"
	"github.com/cirocosta/ev/internal/mcp"
)

func authenticateMCP(
	ctx context.Context,
	local cli.LocalContext,
	options cli.MCPAuthOptions,
) error {
	auth := mcp.Auth{
		Config: mcp.Config{ProfileDir: local.ConfigDir, Workspace: options.Cwd},
		Getenv: local.IO.Getenv,
	}
	if local.IO.In != nil {
		auth.Paste = local.IO.In
	}
	if options.Action == "logout" {
		return auth.Logout(ctx, options.Name)
	}
	return auth.Login(ctx, options.Name, options.OpenURL)
}
