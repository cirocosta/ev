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
	Model   string
	URL     string
	Key     func() (string, error)
	Version string
	// Vision leaves image input enabled when unknown, as gx does.
	Vision *bool
}

// Chat runs ev's native loop against AI Model Router chat completions.
// Reasoning effort is intentionally not sent: the router chooses it.
type Chat struct {
	model  string
	url    string
	key    func() (string, error)
	agent  string
	vision *bool
	client *http.Client
}

var _ Provider = (*Chat)(nil)

// NewChat returns a provider without performing disk or network work.
func NewChat(config ChatConfig) (*Chat, error) {
	if config.Model == "" || config.Key == nil {
		return nil, errors.New("chat completions requires a model and credential source")
	}
	endpoint, err := url.Parse(config.URL)
	if err != nil || endpoint.Host == "" || endpoint.User != nil || endpoint.RawQuery != "" ||
		endpoint.ForceQuery ||
		endpoint.Fragment != "" ||
		(endpoint.Scheme != "http" && endpoint.Scheme != "https") {
		return nil, errors.New("invalid chat completions endpoint")
	}
	return &Chat{
		model:  config.Model,
		url:    config.URL,
		key:    config.Key,
		agent:  "cirocosta/ev/" + config.Version,
		vision: config.Vision,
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
		if request.SingleAttempt || observed || !retry {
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
		err := responseError(response)
		var fault *apiError
		if errors.As(err, &fault) {
			fault.provider = RouterName
		}
		return Response{}, false, err
	}
	if kind := response.Header.Get(
		"Content-Type",
	); kind != "" &&
		!strings.HasPrefix(kind, "text/event-stream") {
		return Response{}, false, errors.New("chat provider did not return an event stream")
	}
	state := chatStream{
		model:  c.model,
		stream: stream,
		calls:  make(map[int]*chatCallState),
		start:  start,
	}
	err = readSSE(response.Body, state.consume)
	if state.observed && errors.Is(err, ErrContextLimit) {
		// the native loop may compact and retry context errors. That is
		// unsafe after output, so keep this failure terminal.
		err = fmt.Errorf("chat completion failed after output: %s", err)
	}
	return state.response(), state.observed, err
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
