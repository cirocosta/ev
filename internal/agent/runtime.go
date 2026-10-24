package agent

import (
	"context"

	"github.com/cirocosta/ev/internal/event"
	"github.com/cirocosta/ev/internal/llm"
	"github.com/cirocosta/ev/internal/tool"
	"github.com/cirocosta/ev/internal/visual"
)

// Runtime runs the loop of one turn against its host: ev's own loop
// with a model provider (Native), or an external agent that brings its
// own loop and tools and reports through the same host. The context
// carries the session's tool.Call, which ev's tools read.
type Runtime interface {
	Run(ctx context.Context, t Turn) (llm.Usage, error)
}

// Turn is what a runtime runs one turn of a session with.
type Turn struct {
	Host Host
	// Session describes the session: its id, directory, project
	// instructions, skills, and parent.
	Session event.Session
	// Env is the environment of the session's commands.
	Env []string
	// Blob reads the attachments of user messages by ref.
	Blob func(ref string) ([]byte, error)
	// Prepare restores requested context, such as the skills a message
	// names, before each model request. It runs on the turn goroutine,
	// outside the host's lock.
	Prepare func(context.Context) error
	// Tools are ev's tools, and Instructions the system prompt that
	// describes them; a runtime with tools of its own ignores both.
	Tools         *tool.Set
	CapturePrompt func(PromptCapture) error
	Instructions  string
}

// PromptCapture carries one prepared prompt and, for native loops, its actual request.
// External agents capture ev's appended prompt only.
type PromptCapture struct {
	event.Prompt
	Request *llm.Request
}

// Native runs turns with ev's own loop and tools against a model
// provider.
type Native struct {
	Provider llm.Provider
	// Window is the model's context size in tokens; zero never compacts.
	Window int
	// CompactAt overrides the automatic compaction threshold; zero uses
	// 80% of the usable window.
	CompactAt int
}

// Run runs one turn with Loop.
func (n Native) Run(ctx context.Context, t Turn) (llm.Usage, error) {
	loop := Loop{
		Validator:     visual.Client{},
		Provider:      n.Provider,
		Tools:         t.Tools,
		Instructions:  t.Instructions,
		Session:       t.Session.ID,
		CacheKey:      t.Session.CacheKey,
		Window:        n.Window,
		CompactAt:     n.CompactAt,
		Blob:          t.Blob,
		BeforeRequest: t.Prepare,
		CapturePrompt: t.CapturePrompt,
	}
	return loop.Run(ctx, t.Host)
}
