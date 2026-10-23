package catalog

import (
	"context"
	"sync"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// Lister turns a provider's live model list into a lookup that fetches
// once per base and keeps the answer after the first success; a failure
// leaves the defaults and retries on the next unknown model.
func Lister(
	list func(ctx context.Context, base, version string) ([]llm.ModelInfo, error),
	version string,
) func(base, id string) (Model, bool) {
	c := &listCache{list: list, version: version, lists: make(map[string][]Model)}
	return c.lookup
}

type listCache struct {
	mu      sync.Mutex
	lists   map[string][]Model
	list    func(ctx context.Context, base, version string) ([]llm.ModelInfo, error)
	version string
}

// fetch converts one fresh listing to catalog models; nil means the
// fetch failed and nothing was cached.
func (c *listCache) fetch(base string) []Model {
	ctx, cancel := context.WithTimeout(context.Background(), 10*time.Second)
	defer cancel()
	fetched, err := c.list(ctx, base, c.version)
	if err != nil {
		return nil
	}
	models := make([]Model, 0, len(fetched))
	for _, info := range fetched {
		models = append(models, Model{
			ID:            info.ID,
			ContextTokens: info.ContextTokens,
			Vision:        &info.Vision,
		})
	}
	return models
}

func (c *listCache) lookup(base, id string) (Model, bool) {
	c.mu.Lock()
	models, ok := c.lists[base]
	c.mu.Unlock()
	if !ok {
		models = c.fetch(base)
		if models == nil {
			return Model{}, false
		}
		c.mu.Lock()
		c.lists[base] = models
		c.mu.Unlock()
	}
	if m, found := builtin(models, id); found {
		return m, true
	}
	// the list answered without this model, so the defaults are a
	// real answer, not a guess.
	return Model{}, true
}
