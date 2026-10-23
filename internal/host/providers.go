package host

import (
	"github.com/cirocosta/ev/internal/catalog"
	"github.com/cirocosta/ev/internal/providerconfig"
)

// codexName also names historical sessions whose provider is empty.
const codexName = "codex"

// builtinConnections seeds a fresh configuration with ev's providers.
func (a *app) builtinConnections(routine string) []providerconfig.Connection {
	var out []providerconfig.Connection
	for _, p := range catalog.All() {
		c := providerconfig.Connection{ID: p.ID, Name: p.Label, Adapter: p.Adapter}
		switch p.Adapter {
		case "codex":
			// the menu is the default, the user's models, and the
			// routine's model; the catalog only describes windows.
			c.Models = unique(append([]string{p.Default}, append(a.paths.models(), routine)...))
		case "claude":
			ids := make([]string, 0, len(p.Models))
			for _, m := range p.Models {
				ids = append(ids, m.ID)
			}
			c.Models = ids
		default:
			ids := []string{p.Default}
			for _, m := range p.Catalog(a.paths.ConfigDir) {
				ids = append(ids, m.ID)
			}
			c.Models = unique(ids)
		}
		out = append(out, c)
	}
	return out
}
