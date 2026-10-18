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
	"net/url"
	"strings"
	"time"
)

// CodexURL is the ChatGPT subscription Responses endpoint.
const CodexURL = "https://chatgpt.com/backend-api/codex/responses"

// CodexConfig configures a Codex provider.
type CodexConfig struct {
	Model string
	// Effort is the reasoning effort; empty or "auto" leaves it to the model.
	Effort string
	// Home is the gx state directory (~/.gx) holding codex-auth.json.
	Home string
	// CodexHome is the Codex CLI directory (~/.codex), read as a fallback.
	CodexHome string
	// Version is the gx version sent in the User-Agent header.
	Version string
	// HTTPClient is optional; redirects are never followed.
	HTTPClient *http.Client
	// URL and TokenURL override the endpoints; URL must be a loopback host.
	URL      string
	TokenURL string
}

// Codex runs model calls against the Codex Responses API with ChatGPT
// subscription credentials.
type Codex struct {
	model  string
	effort string
	agent  string
	url    string
	client *http.Client
	auth   *codexAuth
}

var _ Provider = (*Codex)(nil)

// NewCodex returns a Codex provider for config.
func NewCodex(config CodexConfig) (*Codex, error) {
	if config.Model == "" {
		return nil, errors.New("missing Codex model")
	}
	endpoint := CodexURL
	if config.URL != "" && config.URL != CodexURL {
		parsed, err := url.Parse(config.URL)
		if err != nil || !isLoopback(parsed.Hostname()) {
			return nil, errors.New("invalid Codex endpoint override; a loopback host is required")
		}
		endpoint = config.URL
	}
	client := &http.Client{Transport: modelTransport()}
	if config.HTTPClient != nil {
		client = new(*config.HTTPClient)
	}
	client.CheckRedirect = func(*http.Request, []*http.Request) error {
		return http.ErrUseLastResponse
	}
	return &Codex{
		model:  config.Model,
		effort: config.Effort,
		agent:  "cirocosta/gx/" + config.Version,
		url:    endpoint,
		client: client,
		auth: &codexAuth{
			home:      config.Home,
			codexHome: config.CodexHome,
			tokenURL:  config.TokenURL,
			client:    client,
		},
	}, nil
}

func isLoopback(host string) bool {
	return host == "localhost" || host == "127.0.0.1" || host == "::1"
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

// Complete implements Provider. A stream that fails with server_is_overloaded
// before any output is retried after 1s and then 2s.
func (c *Codex) Complete(ctx context.Context, request Request, stream Stream) (Response, error) {
	body, err := c.body(request)
	if err != nil {
		return Response{}, err
	}
	if stream == nil {
		stream = nopStream{}
	}
	for attempt := 0; ; attempt++ {
		var observed bool
		response, err := c.attempt(ctx, request.Session, body, stream, &observed)
		var fault *apiError
		if attempt >= 2 || observed || !errors.As(err, &fault) ||
			fault.status != 0 || fault.code != "server_is_overloaded" {
			return response, err
		}
		if err := waitRetry(ctx, time.Second<<attempt); err != nil {
			return Response{}, err
		}
	}
}

type nopStream struct{}

func (nopStream) Text(string) {}
func (nopStream) Thinking()   {}

// attempt owns one stream; observed reports output that makes a retry unsafe.
func (c *Codex) attempt(
	ctx context.Context,
	session string,
	body []byte,
	stream Stream,
	observed *bool,
) (Response, error) {
	var secret string
	response, err := retryHTTP(ctx, func() (*http.Response, error) {
		response, token, err := c.send(ctx, session, body, false)
		secret = token
		return response, err
	})
	if err != nil {
		return Response{}, maskError(err, secret)
	}
	defer func() { _ = response.Body.Close() }() // read-only cleanup cannot affect the result.
	if response.StatusCode != http.StatusOK {
		return Response{}, maskError(responseError(response), secret)
	}
	contentType := response.Header.Get("Content-Type")
	if contentType != "" && !strings.HasPrefix(contentType, "text/event-stream") {
		return Response{}, fmt.Errorf("codex did not return an event stream (%q)", contentType)
	}
	state := codexStream{
		model:    c.model,
		stream:   stream,
		items:    make(map[int]responseItem),
		replay:   make(map[int]json.RawMessage),
		observed: observed,
	}
	err = readSSE(response.Body, state.consume)
	return state.response(), maskError(err, secret)
}

// send posts body once, refreshing credentials once if they are rejected.
func (c *Codex) send(
	ctx context.Context,
	session string,
	body []byte,
	force bool,
) (*http.Response, string, error) {
	creds, err := c.auth.credentials(ctx, force)
	if err != nil {
		return nil, "", err
	}
	request, err := http.NewRequestWithContext(
		ctx,
		http.MethodPost,
		c.url,
		bytes.NewReader(body),
	)
	if err != nil {
		return nil, creds.token, err
	}
	request.Header.Set("Authorization", "Bearer "+creds.token)
	request.Header.Set("Accept", "text/event-stream")
	request.Header.Set("Content-Type", "application/json")
	request.Header.Set("User-Agent", c.agent)
	request.Header.Set("OpenAI-Beta", "responses=experimental")
	request.Header.Set("originator", "gx")
	request.Header.Set("chatgpt-account-id", creds.account)
	request.Header.Set("session-id", session)
	response, err := c.client.Do(request)
	if err != nil {
		return nil, creds.token, fmt.Errorf("request codex completion: %w", err)
	}
	if response.StatusCode == http.StatusUnauthorized && !force {
		_ = response.Body.Close() // discard the rejected response before one refresh.
		return c.send(ctx, session, body, true)
	}
	return response, creds.token, nil
}

// apiError is a structured provider failure; status is zero for stream errors.
type apiError struct {
	status  int
	code    string
	message string
}

func (e *apiError) Error() string {
	if e.status != 0 {
		return fmt.Sprintf("codex HTTP %d: %s", e.status, e.message)
	}
	return fmt.Sprintf("codex %s: %s", e.code, e.message)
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

func responseError(response *http.Response) error {
	var body struct {
		Error struct {
			Code    string `json:"code"`
			Message string `json:"message"`
		} `json:"error"`
	}
	message := http.StatusText(response.StatusCode)
	err := json.NewDecoder(io.LimitReader(response.Body, 64<<10)).Decode(&body)
	if err == nil && body.Error.Message != "" {
		message = body.Error.Message
	}
	return &apiError{status: response.StatusCode, code: body.Error.Code, message: message}
}

type maskedError struct {
	cause   error
	message string
}

func (e *maskedError) Error() string { return e.message }
func (e *maskedError) Unwrap() error { return e.cause }

// maskError hides secret from err's message while keeping its chain.
func maskError(err error, secret string) error {
	if err == nil || secret == "" || !strings.Contains(err.Error(), secret) {
		return err
	}
	return &maskedError{cause: err, message: strings.ReplaceAll(err.Error(), secret, "[redacted]")}
}
