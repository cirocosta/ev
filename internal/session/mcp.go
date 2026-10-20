package session

import (
	"os"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/mcp"
	"github.com/cirocosta/ev/internal/tool"
)

// turnTools gives a turn its own MCP servers, closed when the turn ends.
// Protocol sessions and selections stay out of the event fold:
// interrupted calls recover as unknown outcomes, never replayed requests.
func (s *Session) turnTools(info event.Session) (*tool.Set, func()) {
	getenv := s.deps.MCPGetenv
	if getenv == nil {
		getenv = os.Getenv
	}
	manager := mcp.New(mcp.Config{
		ProfileDir: s.deps.ConfigDir,
		Workspace:  info.Cwd,
	}, s.env, getenv)
	return s.tools.WithSkills(info.Skills).WithMCP(manager), func() { _ = manager.Close() }
}
