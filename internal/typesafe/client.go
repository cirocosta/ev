// Package typesafe calls Jev's typed decision API.
package typesafe

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"time"
)

// Fixed production model, endpoint, and per-call time limit.
const (
	Model    = "jev-1.14.0"
	Endpoint = "https://api.typesafe.ai/v1/systemone"
	Timeout  = 20 * time.Second
)

// Client sends bounded requests. Endpoint and HTTP are overrides for tests.
// Production callers leave them empty to use TypeSafe directly.
type Client struct {
	Endpoint string
	HTTP     *http.Client
}

// Ask sends one request without retries or redirects. Errors never include
// provider bodies, credentials, or transport diagnostics that may echo them.
func (c Client) Ask(ctx context.Context, key string, state, questions any) ([]byte, error) {
	body, err := json.Marshal(
		map[string]any{"model": Model, "state": state, "questions": questions},
	)
	if err != nil {
		return nil, err
	}
	ctx, cancel := context.WithTimeout(ctx, Timeout)
	defer cancel()
	endpoint := c.Endpoint
	if endpoint == "" {
		endpoint = Endpoint
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, endpoint, bytes.NewReader(body))
	if err != nil {
		return nil, errors.New("cannot create Jev request")
	}
	req.Header.Set("Authorization", "Bearer "+key)
	req.Header.Set("Content-Type", "application/json")
	client := http.Client{}
	if c.HTTP != nil {
		client = *c.HTTP
	}
	client.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	response, err := client.Do(req)
	if err != nil {
		return nil, errors.Join(errors.New("jev did not answer; try again later"), ctx.Err())
	}
	defer func() { _ = response.Body.Close() }()
	data, err := io.ReadAll(io.LimitReader(response.Body, 64<<10+1))
	if err != nil || len(data) > 64<<10 {
		return nil, errors.New("jev sent an unreadable answer")
	}
	if response.StatusCode != http.StatusOK {
		return nil, fmt.Errorf(
			"jev answered with HTTP status %d; check Decisions credentials or try again later",
			response.StatusCode,
		)
	}
	return data, nil
}
