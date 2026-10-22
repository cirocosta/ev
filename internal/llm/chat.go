package llm

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strings"
	"time"
)

// ChatConfig configures an OpenAI-compatible Chat Completions provider.
// Key is read per call on the turn goroutine, never under a session lock.
type ChatConfig struct {
	// Name is the provider's name. It labels errors and scopes reasoning
	// replay, so it must stay stable across releases.
	Name    string
	Model   string
	URL     string
	Key     func() (string, error)
	Version string
	// Vision leaves image input enabled when unknown, as gx does.
	Vision *bool
	// Auth names the credential sources in hints for rejected keys.
	Auth ChatAuth
	// Headers are sent with every request, such as attribution headers.
	Headers map[string]string
}

// Chat runs ev's native loop against an OpenAI-compatible Chat
// Completions API. Reasoning effort is intentionally not sent: the
// provider chooses it.
type Chat struct {
	name    string
	model   string
	url     string
	key     func() (string, error)
	agent   string
	vision  *bool
	auth    ChatAuth
	headers map[string]string
	client  *http.Client
}

var _ Provider = (*Chat)(nil)

// NewChat returns a provider without performing disk or network work.
func NewChat(config ChatConfig) (*Chat, error) {
	if config.Name == "" || config.Model == "" || config.Key == nil {
		return nil, errors.New("chat completions requires a name, model, and credential source")
	}
	endpoint, err := url.Parse(config.URL)
	if err != nil || endpoint.Host == "" || endpoint.User != nil || endpoint.RawQuery != "" ||
		endpoint.ForceQuery ||
		endpoint.Fragment != "" ||
		(endpoint.Scheme != "http" && endpoint.Scheme != "https") {
		return nil, errors.New("invalid chat completions endpoint")
	}
	return &Chat{
		name:    config.Name,
		model:   config.Model,
		url:     config.URL,
		key:     config.Key,
		agent:   "cirocosta/ev/" + config.Version,
		vision:  config.Vision,
		auth:    config.Auth,
		headers: config.Headers,
		client: &http.Client{
			Transport:     modelTransport(),
			CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		},
	}, nil
}

// Model implements Provider.
func (c *Chat) Model() string { return c.model }

// Complete implements Provider. Never retry after text, reasoning, or a
// tool fragment: doing so could repeat work or duplicate visible output.
func (c *Chat) Complete(ctx context.Context, request Request, stream Stream) (Response, error) {
	body, err := c.body(request)
	if err != nil {
		return Response{}, err
	}
	key, err := c.key()
	if err != nil {
		return Response{}, err
	}
	if stream == nil {
		stream = nopStream{}
	}
	start := time.Now()
	var stats Stats
	for attempt := 1; ; attempt++ {
		response, observed, err := c.attempt(ctx, start, body, key, stream)
		delay, retry := retryDelay(attempt, err, false)
		if request.SingleAttempt || observed || ctx.Err() != nil || !retry {
			stats.FirstOutput = response.Stats.FirstOutput
			response.Stats = stats
			return response, maskChatError(err, key)
		}
		waited := time.Now()
		if err := waitRetry(ctx, delay); err != nil {
			return Response{}, err
		}
		stats.Retries++
		stats.RetryWait += time.Since(waited)
	}
}

func (c *Chat) attempt(
	ctx context.Context,
	start time.Time,
	body []byte,
	key string,
	stream Stream,
) (Response, bool, error) {
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, c.url, bytes.NewReader(body))
	if err != nil {
		return Response{}, false, err
	}
	for name, value := range c.headers {
		request.Header.Set(name, value)
	}
	request.Header.Set("Authorization", "Bearer "+key)
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("Accept", "text/event-stream")
	request.Header.Set("User-Agent", c.agent)
	response, err := c.client.Do(request)
	if err != nil {
		return Response{}, false, fmt.Errorf("request chat completion: %w", err)
	}
	defer func() { _ = response.Body.Close() }() // read-only cleanup cannot affect the result.
	if response.StatusCode != http.StatusOK {
		return Response{}, false, c.rejected(response)
	}
	if kind := response.Header.Get(
		"Content-Type",
	); kind != "" &&
		!strings.HasPrefix(kind, "text/event-stream") {
		return Response{}, false, errors.New("chat provider did not return an event stream")
	}
	state := chatStream{
		provider: c.name,
		auth:     c.auth,
		model:    c.model,
		stream:   stream,
		calls:    make(map[int]*chatCallState),
		start:    start,
	}
	err = readSSE(response.Body, state.consume)
	if state.observed && errors.Is(err, ErrContextLimit) {
		// the native loop may compact and retry context errors. That is
		// unsafe after output, so keep this failure terminal.
		err = fmt.Errorf("chat completion failed after output: %s", err)
	}
	return state.response(), state.observed, err
}

// rejected reads a refused request. Providers that report a context
// overflow only in prose, as OpenRouter does, still let the loop compact.
func (c *Chat) rejected(response *http.Response) error {
	err := responseError(response)
	var fault *apiError
	if !errors.As(err, &fault) {
		return err
	}
	fault.provider = c.name
	fault.hint = c.auth.hint(fault.status, fault.message)
	if fault.status == http.StatusBadRequest && !contextLimitCode(fault.code) &&
		strings.Contains(strings.ToLower(fault.message), "context length") {
		fault.code = "context_length_exceeded"
	}
	return err
}

type maskedChatError struct {
	cause   error
	message string
}

func (e *maskedChatError) Error() string { return e.message }
func (e *maskedChatError) Unwrap() error { return e.cause }
func maskChatError(err error, key string) error {
	if err == nil || key == "" || !strings.Contains(err.Error(), key) {
		return err
	}
	return &maskedChatError{cause: err, message: strings.ReplaceAll(err.Error(), key, "[redacted]")}
}
