package llm

import (
	"context"
	"errors"
	"io"
	"net"
	"net/http"
	"strconv"
	"time"
)

const maxAttempts = 3

// errCredentialsRefreshed permits a counted retry after successful auth repair.
var errCredentialsRefreshed = errors.New("Codex credentials refreshed; retry the request")

// retryBackoff is the first retry delay; it doubles per attempt. tests
// shorten it.
var retryBackoff = time.Second

// retryDelay reports whether a failed attempt that produced no output may
// be retried and how long to wait first. refresh retries at once with new
// credentials. failures after a request may have reached the provider are
// retried only when the provider says so.
func retryDelay(attempt int, err error, refresh bool) (time.Duration, bool) {
	if err == nil || attempt >= maxAttempts {
		return 0, false
	}
	if refresh {
		return 0, true
	}
	backoff := retryBackoff << (attempt - 1)
	var fault *apiError
	if !errors.As(err, &fault) {
		var dial *net.OpError
		return backoff, errors.As(err, &dial) && dial.Op == "dial"
	}
	if fault.status == 0 {
		return backoff, retryStatuslessCode(fault.code)
	}
	switch fault.status {
	case http.StatusTooManyRequests,
		http.StatusBadGateway,
		http.StatusServiceUnavailable,
		http.StatusGatewayTimeout:
	default:
		return 0, false
	}
	seconds, parseErr := strconv.Atoi(fault.retryAfter)
	if parseErr != nil || seconds < 0 {
		return backoff, true
	}
	return time.Duration(min(seconds, 10)) * time.Second, true
}

// retryStatuslessCode decides a retry for a stream fault that carries a
// code but no HTTP status. Some providers, OpenRouter included, report
// mid-stream rate limits and upstream failures as a bare numeric code.
// Safe to retry only when no output was observed, which callers check.
func retryStatuslessCode(code string) bool {
	if code == "server_is_overloaded" {
		return true
	}
	n, err := strconv.Atoi(code)
	return err == nil && (n == http.StatusTooManyRequests || n >= 500)
}

func waitRetry(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-ctx.Done():
	case <-timer.C:
	}
	return ctx.Err()
}

// Transient reports failures safe to retry for a summary-only request.
func Transient(err error) bool {
	if errors.Is(err, errCredentialsRefreshed) ||
		errors.Is(err, context.DeadlineExceeded) || errors.Is(err, io.EOF) ||
		errors.Is(err, io.ErrUnexpectedEOF) || errors.Is(err, errStreamRead) {
		return true
	}
	var fault *apiError
	if errors.As(err, &fault) &&
		(fault.status >= 500 || fault.status == http.StatusRequestTimeout) {
		return true
	}
	var transport net.Error
	if errors.As(err, &transport) {
		return true
	}
	_, retry := retryDelay(1, err, false)
	return retry
}
