package llm

import (
	"context"
	"errors"
	"net"
	"net/http"
	"strconv"
	"time"
)

const maxAttempts = 3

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
		return backoff, fault.code == "server_is_overloaded"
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

func waitRetry(ctx context.Context, delay time.Duration) error {
	timer := time.NewTimer(delay)
	defer timer.Stop()
	select {
	case <-ctx.Done():
	case <-timer.C:
	}
	return ctx.Err()
}
