package inference

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/cirocosta/ev/internal/llm"
)

// Pump serves inference until cancellation or a protocol failure. Detaching does
// not cancel the worker's pending call. A replacement Pump may repeat inference
// if the previous Pump stopped before delivering its response.
func Pump(ctx context.Context, baseURL, token, session string, provider llm.Provider) error {
	if err := validateURL(baseURL); err != nil {
		return err
	}
	transport := http.DefaultTransport.(*http.Transport).Clone()
	transport.Proxy = nil
	defer transport.CloseIdleConnections()
	client := &http.Client{
		Transport:     transport,
		Timeout:       11 * time.Minute,
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
	}
	baseURL = strings.TrimRight(baseURL, "/")
	for {
		request, err := poll(ctx, client, baseURL, token, session)
		if err != nil {
			return err
		}
		if request.Session != session {
			return errors.New("inference session does not match expected child")
		}
		if err := rejectAttachments(request.Messages); err != nil {
			return err
		}
		result := complete(ctx, request, session, provider)
		if err := deliver(ctx, client, baseURL, token, session, result); err != nil {
			return err
		}
	}
}

func validateURL(baseURL string) error {
	u, err := url.Parse(baseURL)
	if err != nil {
		return err
	}
	if (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" || u.User != nil ||
		u.RawQuery != "" ||
		u.Fragment != "" {
		return errors.New("invalid inference base URL")
	}
	return nil
}

func exchange(
	ctx context.Context,
	client *http.Client,
	method, endpoint, token, session string,
	body []byte,
) (*http.Response, error) {
	request, err := http.NewRequestWithContext(ctx, method, endpoint, bytes.NewReader(body))
	if err != nil {
		return nil, err
	}
	request.Header.Set("Authorization", "Bearer "+token)
	request.Header.Set("X-Ev-Client", session)
	if method == http.MethodPost {
		request.Header.Set("Content-Type", "application/json")
	}
	return client.Do(request)
}

func poll(
	ctx context.Context,
	client *http.Client,
	baseURL, token, session string,
) (wireRequest, error) {
	// a worker can run tools longer than one HTTP deadline between inference calls.
	for {
		request, err := pollOnce(ctx, client, baseURL, token, session)
		if err == nil || !errors.Is(err, context.DeadlineExceeded) || ctx.Err() != nil {
			return request, err
		}
	}
}

func pollOnce(
	ctx context.Context,
	client *http.Client,
	baseURL, token, session string,
) (wireRequest, error) {
	var request wireRequest
	response, err := exchange(
		ctx,
		client,
		http.MethodGet,
		baseURL+"/v1/inference/request",
		token,
		session,
		nil,
	)
	if err != nil {
		return request, err
	}
	defer func() { _ = response.Body.Close() }()
	if response.StatusCode != http.StatusOK {
		return request, fmt.Errorf("inference poll: HTTP %d", response.StatusCode)
	}
	err = decode(response.Body, &request)
	if err == nil && request.ID == "" {
		err = errors.New("inference request has no ID")
	}
	return request, err
}

func complete(
	ctx context.Context,
	request wireRequest,
	session string,
	provider llm.Provider,
) wireResponse {
	ctx, cancel := context.WithTimeout(ctx, 10*time.Minute)
	defer cancel()
	response, err := provider.Complete(
		ctx,
		llm.Request{
			Session:      session,
			Instructions: request.Instructions,
			Messages:     request.Messages,
			Tools:        request.Tools,
		},
		nil,
	)
	result := wireResponse{ID: request.ID, Response: response}
	if err != nil {
		result.Error = err.Error()
		result.ContextLimit = errors.Is(err, llm.ErrContextLimit)
	}
	return result
}

func deliver(
	ctx context.Context,
	client *http.Client,
	baseURL, token, session string,
	result wireResponse,
) error {
	body, err := json.Marshal(result)
	if err != nil {
		return err
	}
	if len(body) > maxBody {
		body, _ = json.Marshal(
			wireResponse{ID: result.ID, Error: "inference response exceeds 16 MiB limit"},
		)
	}
	for {
		response, err := exchange(
			ctx,
			client,
			http.MethodPost,
			baseURL+"/v1/inference/response",
			token,
			session,
			body,
		)
		if err == nil {
			retry, deliveryErr := deliveryStatus(response)
			if !retry {
				return deliveryErr
			}
		}
		if err := pause(ctx); err != nil {
			return err
		}
	}
}

func deliveryStatus(response *http.Response) (bool, error) {
	_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 4096))
	_ = response.Body.Close()
	switch response.StatusCode {
	case http.StatusNoContent, http.StatusConflict:
		return false, nil
	case http.StatusTooManyRequests:
		return true, nil
	default:
		if response.StatusCode >= 500 {
			return true, nil
		}
		return false, fmt.Errorf("inference delivery: HTTP %d", response.StatusCode)
	}
}

func pause(ctx context.Context) error {
	timer := time.NewTimer(100 * time.Millisecond)
	defer timer.Stop()
	select {
	case <-ctx.Done():
		return ctx.Err()
	case <-timer.C:
		return nil
	}
}
