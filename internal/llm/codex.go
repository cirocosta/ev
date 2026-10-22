package llm

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"time"
)

// codexURL is the ChatGPT subscription Responses endpoint.
const codexURL = "https://chatgpt.com/backend-api/codex/responses"

// CodexConfig configures a Codex provider.
type CodexConfig struct {
	Model string
	// Effort is the reasoning effort; empty or "auto" leaves it to the model.
	Effort string
	// Home is the ev configuration directory (~/.ev), which may hold codex-auth.json.
	Home string
	// CodexHome is the Codex CLI directory (~/.codex), read as a fallback.
	CodexHome string
	// Version is the ev version sent in the User-Agent header.
	Version string
}

// Codex runs model calls against the Codex Responses API with ChatGPT
// subscription credentials.
type Codex struct {
	model  string
	effort string
	agent  string
	// client never follows redirects; tests replace its transport.
	client *http.Client
	auth   *codexAuth
}

var _ Provider = (*Codex)(nil)

// NewCodex returns a Codex provider for config.
func NewCodex(config CodexConfig) (*Codex, error) {
	if config.Model == "" {
		return nil, errors.New("missing Codex model")
	}
	client := &http.Client{
		Transport: modelTransport(),
		CheckRedirect: func(*http.Request, []*http.Request) error {
			return http.ErrUseLastResponse
		},
	}
	return &Codex{
		model:  config.Model,
		effort: config.Effort,
		agent:  "cirocosta/ev/" + config.Version,
		client: client,
		auth: &codexAuth{
			home:      config.Home,
			codexHome: config.CodexHome,
			client:    client,
		},
	}, nil
}

func modelTransport() *http.Transport {
	return &http.Transport{
		Proxy: http.ProxyFromEnvironment,
		DialContext: (&net.Dialer{
			Timeout:   30 * time.Second,
			KeepAlive: 30 * time.Second,
		}).DialContext,
		ForceAttemptHTTP2:     true,
		MaxIdleConns:          16,
		TLSHandshakeTimeout:   10 * time.Second,
		ResponseHeaderTimeout: 60 * time.Second,
	}
}

// Model implements Provider.
func (c *Codex) Model() string { return c.model }

// Complete implements Provider. an attempt is retried, up to maxAttempts in
// total, only while it produced no output: once with refreshed credentials
// after HTTP 401, and after transient failures accepted by retryDelay.
func (c *Codex) Complete(ctx context.Context, request Request, stream Stream) (Response, error) {
	body, err := c.body(request)
	if err != nil {
		return Response{}, err
	}
	if stream == nil {
		stream = nopStream{}
	}
	if request.SingleAttempt {
		return c.singleAttempt(ctx, request.Session, body, stream)
	}
	return c.complete(ctx, request.Session, body, stream)
}

func (c *Codex) complete(
	ctx context.Context,
	session string,
	body []byte,
	stream Stream,
) (Response, error) {
	var refresh, refreshed bool
	var stats Stats
	start := time.Now()
	for attempt := 1; ; attempt++ {
		response, observed, err := c.attempt(ctx, start, session, body, refresh, stream)
		refresh = !refreshed && unauthorized(err)
		refreshed = refreshed || refresh
		delay, retry := retryDelay(attempt, err, refresh)
		if observed || ctx.Err() != nil || !retry {
			stats.FirstOutput = response.Stats.FirstOutput
			response.Stats = stats
			return response, err
		}
		waited := time.Now()
		if err := waitRetry(ctx, delay); err != nil {
			return Response{}, err
		}
		stats.Retries++
		stats.RetryWait += time.Since(waited)
	}
}

// singleAttempt leaves completion retries to the caller, but repairs rejected
// credentials now so the next counted attempt can use the refreshed token.
func (c *Codex) singleAttempt(
	ctx context.Context,
	session string,
	body []byte,
	stream Stream,
) (Response, error) {
	return c.singleAttemptMode(ctx, session, body, stream, false)
}

func (c *Codex) singleAttemptMode(
	ctx context.Context,
	session string,
	body []byte,
	stream Stream,
	compact bool,
) (Response, error) {
	response, observed, err := c.attemptMode(ctx, time.Now(), session, body, false, stream, compact)
	if observed || !unauthorized(err) {
		return response, err
	}
	if _, refreshErr := c.auth.credentials(ctx, true); refreshErr != nil {
		return response, refreshErr
	}
	return response, fmt.Errorf("%w: %w", errCredentialsRefreshed, err)
}

func unauthorized(err error) bool {
	var fault *apiError
	return errors.As(err, &fault) && fault.status == http.StatusUnauthorized
}

type nopStream struct{}

func (nopStream) Text(string) {}
func (nopStream) Thinking()   {}

// attempt posts body once and reads its stream; observed reports output
// that makes a retry unsafe. refresh forces new credentials first. start
// is when the call started, which first output is measured from.
func (c *Codex) attempt(
	ctx context.Context,
	start time.Time,
	session string,
	body []byte,
	refresh bool,
	stream Stream,
) (Response, bool, error) {
	return c.attemptMode(ctx, start, session, body, refresh, stream, false)
}

func (c *Codex) attemptMode(
	ctx context.Context,
	start time.Time,
	session string,
	body []byte,
	refresh bool,
	stream Stream,
	compact bool,
) (Response, bool, error) {
	creds, err := c.auth.credentials(ctx, refresh)
	if err != nil {
		return Response{}, false, err
	}
	request, err := http.NewRequestWithContext(
		ctx,
		http.MethodPost,
		codexURL,
		bytes.NewReader(body),
	)
	if err != nil {
		return Response{}, false, err
	}
	request.Header.Set("Authorization", "Bearer "+creds.token)
	request.Header.Set("Accept", "text/event-stream")
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("User-Agent", c.agent)
	request.Header.Set("OpenAI-Beta", "responses=experimental")
	if compact {
		request.Header.Set("x-codex-beta-features", "remote_compaction_v2")
	}
	request.Header.Set("originator", "ev")
	request.Header.Set("chatgpt-account-id", creds.account)
	request.Header.Set("session-id", session)
	response, err := c.client.Do(request)
	if err != nil {
		return Response{}, false, fmt.Errorf("request codex completion: %w", err)
	}
	defer func() { _ = response.Body.Close() }() // read-only cleanup cannot affect the result.
	if response.StatusCode != http.StatusOK {
		return Response{}, false, responseError(response)
	}
	contentType := response.Header.Get("Content-Type")
	if contentType != "" && !strings.HasPrefix(contentType, "text/event-stream") {
		return Response{}, false, fmt.Errorf(
			"codex did not return an event stream (%q)",
			contentType,
		)
	}
	if compact {
		return c.readCompaction(response.Body)
	}
	state := codexStream{
		model:  c.model,
		stream: stream,
		items:  make(map[int]responseItem),
		start:  start,
	}
	err = readSSE(response.Body, state.consume)
	return state.response(), state.observed, err
}

// apiError is a structured provider failure; status is zero for stream errors.
type apiError struct {
	provider   string
	status     int
	code       string
	message    string
	retryAfter string
	// hint tells the user what to do next, when the provider knows.
	hint string
}

func (e *apiError) Error() string {
	provider := e.provider
	if provider == "" {
		provider = "codex"
	}
	message := e.message
	if e.hint != "" {
		message = strings.TrimRight(message, ".") + "; " + e.hint
	}
	if e.status != 0 {
		return fmt.Sprintf("%s HTTP %d: %s", provider, e.status, message)
	}
	return fmt.Sprintf("%s %s: %s", provider, e.code, message)
}

func (e *apiError) Is(target error) bool {
	return target == ErrContextLimit && contextLimitCode(e.code)
}

func contextLimitCode(code string) bool {
	switch code {
	case "context_length_exceeded", "context_window_exceeded", "input_too_long":
		return true
	default:
		return false
	}
}

// responseError reads a rejected response. the provider never echoes the
// bearer token, and net/http errors never include request headers, so
// errors carry no credentials and need no masking.
func responseError(response *http.Response) error {
	var body struct {
		Error responseFault `json:"error"`
	}
	message := http.StatusText(response.StatusCode)
	err := json.NewDecoder(io.LimitReader(response.Body, 64<<10)).Decode(&body)
	if err == nil && body.Error.Message != "" {
		message = body.Error.Message
	}
	return &apiError{
		status:     response.StatusCode,
		code:       string(body.Error.Code),
		message:    message,
		retryAfter: response.Header.Get("Retry-After"),
	}
}
