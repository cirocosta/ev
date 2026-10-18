package llm

import (
	"context"
	"errors"
	"net"
	"net/http"
	"net/url"
	"strconv"
	"syscall"
	"time"
)

// retryHTTP retries rejected HTTP requests and transient dial failures.
// failures after connecting can leave delivery ambiguous and are not retried.
func retryHTTP(ctx context.Context, send func() (*http.Response, error)) (*http.Response, error) {
	for attempt := 0; ; attempt++ {
		response, err := send()
		delay, retry := retryDelay(attempt, response, err)
		if !retry {
			return response, err
		}
		if response != nil {
			_ = response.Body.Close() // discard the explicitly rejected attempt before retrying.
		}
		if err := waitRetry(ctx, delay); err != nil {
			return nil, err
		}
	}
}

func retryBackoff(attempt int) time.Duration {
	return time.Duration(1<<attempt) * 200 * time.Millisecond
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

// retryDelay decides whether a failed or rejected attempt may be retried and
// how long to wait. an error without a response may be a dial failure; an
// error with a response leaves the response unusable and never retries.
func retryDelay(attempt int, response *http.Response, err error) (time.Duration, bool) {
	if attempt == 2 {
		return 0, false
	}
	if err != nil {
		if response != nil || !retryTransport(err) {
			return 0, false
		}
		return retryBackoff(attempt), true
	}
	if !retryStatus(response.StatusCode) {
		return 0, false
	}
	delay := retryBackoff(attempt)
	if seconds, parseErr := strconv.Atoi(
		response.Header.Get("Retry-After"),
	); parseErr == nil && seconds >= 0 {
		delay = time.Duration(min(seconds, 10)) * time.Second
	}
	return delay, true
}

func retryStatus(status int) bool {
	switch status {
	case http.StatusTooManyRequests,
		http.StatusBadGateway,
		http.StatusServiceUnavailable,
		http.StatusGatewayTimeout:
		return true
	default:
		return false
	}
}

// retryTransport permits transient dial failures before request delivery.
// caller cancellation, deadlines, and failures after connecting do not retry.
func retryTransport(err error) bool {
	if errors.Is(err, context.Canceled) || errors.Is(err, context.DeadlineExceeded) {
		return false
	}
	var urlError *url.Error
	if !errors.As(err, &urlError) {
		return false
	}
	var operation *net.OpError
	if !errors.As(urlError.Err, &operation) || operation.Op != "dial" {
		return false
	}
	cause := operation.Err
	var netError net.Error
	if errors.As(cause, &netError) && netError.Timeout() {
		return true
	}
	var errno syscall.Errno
	if errors.As(cause, &errno) {
		switch errno {
		case syscall.ECONNRESET, syscall.ECONNREFUSED:
			return true
		}
	}
	return false
}
