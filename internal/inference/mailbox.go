// Package inference relays worker inference to a host-owned provider.
package inference

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"sync"

	"github.com/cirocosta/ev/internal/llm"
)

const maxBody = 16 << 20

// wireRequest deliberately excludes llm.Request.Blob and any model selection.
type wireRequest struct {
	ID           string
	Session      string
	Instructions string
	Messages     []llm.Message
	Tools        []llm.ToolSpec
}

type wireResponse struct {
	ID           string
	Response     llm.Response
	Error        string
	ContextLimit bool
}

type pending struct {
	request   wireRequest
	body      []byte
	result    chan wireResponse
	delivered bool
}

// Mailbox holds one inference call. Its state is in memory, not durable storage.
type Mailbox struct {
	model   string
	mu      sync.Mutex
	pending *pending
	changed chan struct{}
}

var _ llm.Provider = (*Mailbox)(nil)

// New creates a mailbox advertising model to the worker.
func New(model string) *Mailbox { return &Mailbox{model: model, changed: make(chan struct{})} }

// Model returns the worker-facing model identifier.
func (m *Mailbox) Model() string { return m.model }

func rejectAttachments(messages []llm.Message) error {
	for _, message := range messages {
		if len(message.Attachments) != 0 {
			return errors.New("inference relay does not support attachments")
		}
	}
	return nil
}

// Complete waits for a final response; stream is intentionally unused.
func (m *Mailbox) Complete(
	ctx context.Context,
	request llm.Request,
	_ llm.Stream,
) (llm.Response, error) {
	if err := rejectAttachments(request.Messages); err != nil {
		return llm.Response{}, err
	}
	p := &pending{
		request: wireRequest{
			ID:           rand.Text(),
			Session:      request.Session,
			Instructions: request.Instructions,
			Messages:     request.Messages,
			Tools:        request.Tools,
		},
		result: make(chan wireResponse, 1),
	}
	body, err := json.Marshal(p.request)
	if err != nil {
		return llm.Response{}, err
	}
	if len(body) > maxBody {
		return llm.Response{}, errors.New("inference request exceeds 16 MiB limit")
	}
	p.body = body
	if err := m.install(ctx, p); err != nil {
		return llm.Response{}, err
	}
	defer m.clear(p)
	select {
	case <-ctx.Done():
		return llm.Response{}, ctx.Err()
	case result := <-p.result:
		if result.ContextLimit {
			return result.Response, fmt.Errorf("%w: %s", llm.ErrContextLimit, result.Error)
		}
		if result.Error != "" {
			return result.Response, errors.New(result.Error)
		}
		return result.Response, nil
	}
}

func (m *Mailbox) install(ctx context.Context, p *pending) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if err := ctx.Err(); err != nil {
		return err
	}
	if m.pending != nil {
		return errors.New("inference mailbox already has a pending call")
	}
	m.pending = p
	m.notify()
	return nil
}

func (m *Mailbox) notify() { close(m.changed); m.changed = make(chan struct{}) }

func (m *Mailbox) clear(p *pending) {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.pending == p {
		m.pending = nil
		m.notify()
	}
}

// Handler exposes full inference paths. The enclosing server must authenticate them.
func (m *Mailbox) Handler() http.Handler {
	mux := http.NewServeMux()
	mux.HandleFunc("GET /v1/inference/request", m.get)
	mux.HandleFunc("POST /v1/inference/response", m.post)
	return mux
}

func (m *Mailbox) get(w http.ResponseWriter, r *http.Request) {
	for {
		m.mu.Lock()
		p, changed := m.pending, m.changed
		ready := p != nil && !p.delivered
		m.mu.Unlock()
		if ready {
			w.Header().Set("Content-Type", "application/json")
			_, _ = w.Write(p.body)
			return
		}
		select {
		case <-r.Context().Done():
			return
		case <-changed:
		}
	}
}

func decode(body io.Reader, value any) error {
	data, err := io.ReadAll(io.LimitReader(body, maxBody+1))
	if err != nil {
		return err
	}
	if len(data) > maxBody {
		return errors.New("inference body exceeds 16 MiB limit")
	}
	return json.Unmarshal(data, value)
}

func (m *Mailbox) post(w http.ResponseWriter, r *http.Request) {
	var result wireResponse
	if err := decode(r.Body, &result); err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	m.mu.Lock()
	p := m.pending
	if p == nil || p.request.ID != result.ID || p.delivered {
		m.mu.Unlock()
		http.Error(w, "stale inference response", http.StatusConflict)
		return
	}
	p.delivered = true
	p.result <- result
	m.notify()
	m.mu.Unlock()
	w.WriteHeader(http.StatusNoContent)
}
