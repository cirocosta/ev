package session

import (
	"context"
	"os"

	"github.com/cirocosta/ev/internal/agent"
	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/tool"
)

// turnTools keeps protocol sessions and selection out of the event fold:
// interrupted calls recover as unknown outcomes, never replayed requests.
func (s *Session) turnTools(
	ctx context.Context,
	runtime agent.Runtime,
	info event.Session,
) (*tool.Set, func(), error) {
	tools := s.tools.WithSkills(info.Skills)
	switch runtime.(type) {
	case agent.Native, *agent.Native:
	default:
		return tools, func() {}, nil
	}
	getenv := s.deps.MCPGetenv
	if getenv == nil {
		getenv = os.Getenv
	}
	manager, err := mcp.Open(ctx, mcp.Config{
		ProfileDir: s.deps.ConfigDir,
		Workspace:  info.Cwd,
	}, s.env, getenv)
	if err != nil {
		return nil, nil, err
	}
	return tools.WithMCP(manager), func() { _ = manager.Close() }, nil
}
